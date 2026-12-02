//! 候选先在独立realm完整初始化；一次core命令切换全部发现，不重启旧工厂
//!
//! 调用方持 Manager 操作锁；core 的 expected/revision 是切换一致性的权威
//! 迁移与所有权检查复用 host，guard 只负责未提交候选的取消/错误回收
use super::*;
use composition_core::{DiscoveryChange, FiberId, RealmId, Runtime, View};

/// 配置声明和业务发现使用同一个屏障；准备阶段冻结旧身份，不能各自提交。
pub(super) struct CandidatePublication {
    view: View,
    expected: BTreeMap<String, Option<composition_core::BindingId>>,
}
impl CandidatePublication {
    pub(super) async fn prepare(
        application: &Application,
        config: &ComponentConfig,
        parent: Option<&GuestContext>,
    ) -> Result<Self> {
        let destination = parent.map_or_else(View::default, GuestContext::view);
        let mut expected = BTreeMap::new();
        for interface in config.interfaces() {
            // 新接口的契约稍后由代码准备阶段登记；当前不存在即冻结为None。
            let binding =
                if application.interfaces().describe(&interface).is_ok() {
                    let key = application
                        .interfaces()
                        .service_key(&interface)
                        .map_err(bridge)?;
                    application
                        .runtime()
                        .provider(key, destination.clone())
                        .await
                        .map_err(|error| bridge(error.into()))?
                } else {
                    None
                };
            expected.insert(interface, binding);
        }
        let view = destination.stage_publication(
            expected.values().filter_map(|id| *id).collect(),
        );
        Ok(Self { view, expected })
    }
    pub(super) fn view(&self) -> View {
        self.view.clone()
    }
}

struct CandidateGuard {
    runtime: Runtime,
    root: Option<FiberId>,
}
/// 已完成发现切换的候选身份，以及提交后无法回滚的权威恢复错误
pub(super) struct Committed {
    /// 新候选的所有权根
    pub id: FiberId,
    /// 切换成功后的迁移finish失败；不能当作候选未提交
    pub authority_error: Option<Error>,
}
impl Drop for CandidateGuard {
    fn drop(&mut self) {
        if let Some(root) = self.root {
            let _ = self.runtime.request_dispose(root);
        }
    }
}

impl Manager {
    /// 独立 realm 激活完整候选并校验所有权，再一次 cutover 发布
    /// 未提交时 guard 请求回收候选；提交后保留真实 authority 错误供调用方报告
    pub(super) async fn commit_prepared(
        &self,
        prepared: &Prepared,
        parent: Option<&GuestContext>,
        grant: Option<&composition_compat::CapabilityGrant>,
        migrations: &mut [migration::Migration],
        publication: CandidatePublication,
    ) -> Result<Committed> {
        let runtime = self.application.runtime();
        let destination = parent.map_or_else(View::default, GuestContext::view);
        let realm = RealmId::new();
        let mut staging = publication.view;
        let mut changes = Vec::new();
        for interface in prepared.config.interfaces() {
            let key = self
                .application
                .interfaces()
                .service_key(&interface)
                .map_err(bridge)?;
            let expected =
                publication.expected.get(&interface).copied().ok_or_else(
                    || Error::Protocol("候选导出集合在准备后改变".into()),
                )?;
            staging = staging.isolate_service(key, realm);
            changes.push((key, expected));
        }
        let id = if let Some(parent) = parent {
            self.application
                .mount_in_view(
                    parent,
                    prepared.component.clone(),
                    staging.clone(),
                )
                .await
        } else {
            self.application
                .mount(prepared.component.clone(), staging.clone())
                .await
        }
        .map_err(|error| candidate_error(&staging, bridge(error)))?;
        let mut guard = CandidateGuard {
            runtime: runtime.clone(),
            root: Some(id),
        };
        if let Some(graph) = &prepared.graph {
            graph
                .wait_ready(&self.application, id)
                .await
                .map_err(bridge)?;
        }
        if let Some(graph) = &prepared.native_graph {
            graph
                .wait_ready(&self.application, id)
                .await
                .map_err(bridge)?;
        }
        let mut batch = Vec::new();
        for (key, expected) in changes {
            let candidate = runtime
                .provider(key, staging.clone())
                .await
                .map_err(|error| bridge(error.into()))?
                .ok_or_else(|| {
                    Error::Protocol("候选完整激活但没有发布声明服务".into())
                })?;
            batch.push(DiscoveryChange {
                key,
                expected,
                candidate,
                view: destination.clone(),
            });
        }
        let ownership = self.application.status().await.map_err(bridge)?;
        composition_host::ownership::check_replacement(
            &ownership,
            &batch
                .iter()
                .filter_map(|change| change.expected.map(|id| id.fiber))
                .collect::<Vec<_>>(),
        )
        .map_err(bridge)?;
        for migration in migrations.iter_mut() {
            migration.transfer(staging.clone()).await.map_err(bridge)?;
        }
        let managed = self
            .records
            .borrow()
            .values()
            .map(|record| record.id)
            .collect::<Vec<_>>();
        let revision = runtime
            .discovery_revision()
            .await
            .map_err(|error| bridge(error.into()))?;
        if let Some(grant) = grant {
            grant.check().map_err(bridge)?;
        }
        // revision 与 expected 身份共同约束切换；确认提交后才解除候选回收守卫
        let committed = runtime
            .cutover(revision, batch)
            .await
            .map_err(|error| bridge(error.into()))?;
        guard.root = None;
        let mut authority_error = None;
        for migration in migrations.iter_mut() {
            if let Err(error) = migration.finish().await {
                authority_error = Some(Error::PartialEffects(format!(
                    "发现已提交，authority恢复失败：{error}"
                )));
            }
        }
        // 清理只提交给core，不在已提交发现后声称外部副作用已回滚
        let covered = composition_host::ownership::covered_roots(
            &ownership,
            &managed,
            &committed.displaced,
        );
        for displaced in composition_host::ownership::retirement_roots(
            &ownership,
            &covered,
            &committed.displaced,
        ) {
            runtime
                .request_dispose(displaced)
                .map_err(|error| bridge(error.into()))?;
        }
        Ok(Committed {
            id,
            authority_error,
        })
    }
}

fn candidate_error(staging: &View, error: Error) -> Error {
    if staging
        .publication()
        .is_some_and(|publication| publication.has_shared_effects())
    {
        Error::PartialEffects(format!(
            "候选未发布；旧发现与注册保留，但UI初始化已修改共享内容：{error}"
        ))
    } else {
        error
    }
}
