//! 候选先在独立realm完整初始化；一次core命令切换全部发现，不重启旧工厂
use super::*;
use composition_core::{DiscoveryChange, FiberId, RealmId, Runtime, View};

struct CandidateGuard {
    runtime: Runtime,
    root: Option<FiberId>,
}
pub(super) struct Committed {
    pub id: FiberId,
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
    pub(super) async fn commit_prepared(
        &self,
        prepared: &Prepared,
        parent: Option<&GuestContext>,
        grant: Option<&composition_compat::CapabilityGrant>,
        migrations: &mut [migration::Migration],
    ) -> Result<Committed> {
        let runtime = self.application.runtime();
        let destination = parent.map_or_else(View::default, GuestContext::view);
        let realm = RealmId::new();
        let mut staging = destination.clone();
        let mut changes = Vec::new();
        for interface in prepared.config.interfaces() {
            let key = self
                .application
                .interfaces()
                .service_key(&interface)
                .map_err(bridge)?;
            let expected = runtime
                .provider(key, destination.clone())
                .await
                .map_err(|error| bridge(error.into()))?;
            staging = staging.isolate_service(key, realm);
            changes.push((key, expected));
        }
        staging = staging.stage_publication(
            changes
                .iter()
                .filter_map(|(_, expected)| *expected)
                .collect(),
        );
        let id = if let Some(parent) = parent {
            self.application
                .mount_in_view(parent, prepared.component.clone(), staging.clone())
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
        let mut batch = Vec::new();
        for (key, expected) in changes {
            let candidate = runtime
                .provider(key, staging.clone())
                .await
                .map_err(|error| bridge(error.into()))?
                .ok_or_else(|| Error::Protocol("候选完整激活但没有发布声明服务".into()))?;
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
        let covered =
            composition_host::ownership::covered_roots(&ownership, &managed, &committed.displaced);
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
