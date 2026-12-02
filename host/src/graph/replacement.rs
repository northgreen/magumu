//! 图管理的真实替换：私有realm初始化，Runtime原子发现，失败不重激活旧实例
use super::*;
use composition_core::{DiscoveryChange, FiberId, RealmId, Runtime, View};

struct CandidateLease {
    runtime: Runtime,
    root: Option<FiberId>,
}
impl Drop for CandidateLease {
    fn drop(&mut self) {
        if let Some(root) = self.root {
            let _ = self.runtime.request_dispose(root);
        }
    }
}

impl ControlState {
    pub(super) async fn replace(
        &self,
        expected_revision: u64,
        candidate: u64,
    ) -> Result<u64> {
        self.check_revision(expected_revision)?;
        let _operation = self.authority.0.operation.lock().await;
        self.check_revision(expected_revision)?;
        let app = &self.authority.0.application;
        let runtime = app.runtime();
        let graph = self
            .authority
            .0
            .state
            .borrow()
            .candidates
            .get(&candidate)
            .cloned()
            .ok_or_else(|| Error::InvalidOperation("未知装配候选".into()))?;
        self.check_revision(graph.revision)?;
        graph.graph.register_contracts(&app.interfaces())?;
        let actual = runtime.discovery_revision().await?;
        if actual != graph.runtime_revision {
            return Err(Error::RevisionConflict {
                expected: graph.runtime_revision,
                actual,
            });
        }
        let mut transitions = crate::authority::Transition::discover(
            app,
            &graph
                .providers
                .iter()
                .map(|(name, _)| name.clone())
                .collect::<Vec<_>>(),
        )
        .await?;
        let directory = self.directory()?;
        for transition in &transitions {
            let (name, object) = transition.capability();
            directory.grant_capability(name, object)?;
        }
        let mut assembly = graph.graph.assembly(app, directory)?;
        for transition in &transitions {
            assembly = transition.retain_inputs(assembly);
        }
        let definition =
            assembly.component(app.executor(), app.interfaces())?;
        let realm = RealmId::new();
        let mut staging = View::default();
        for (name, _) in &graph.providers {
            staging = staging
                .isolate_service(app.interfaces().service_key(name)?, realm);
        }
        staging = staging.stage_publication(
            graph
                .providers
                .iter()
                .filter_map(|(_, expected)| *expected)
                .collect(),
        );
        let root = app.mount(definition, staging.clone()).await?;
        let mut lease = CandidateLease {
            runtime: runtime.clone(),
            root: Some(root),
        };
        graph.graph.wait_ready(app, root).await?;
        let mut batch = Vec::new();
        for (name, expected) in &graph.providers {
            let key = app.interfaces().service_key(name)?;
            let binding =
                runtime.provider(key, staging.clone()).await?.ok_or_else(
                    || Error::InvalidDefinition("候选没有发布声明服务".into()),
                )?;
            batch.push(DiscoveryChange {
                key,
                expected: *expected,
                candidate: binding,
                view: View::default(),
            });
        }
        // 在发现提交前捕获所有权；之后的判断是纯计算，不增加提交后失败边界
        let ownership = app.status().await?;
        crate::ownership::check_replacement(
            &ownership,
            &graph
                .providers
                .iter()
                .filter_map(|(_, expected)| expected.map(|id| id.fiber))
                .collect::<Vec<_>>(),
        )?;
        transfer_or_abort(&mut transitions, staging.clone()).await?;
        let commit = async {
            let revision = runtime.discovery_revision().await?;
            self.check_revision(expected_revision)?;
            runtime.cutover(revision, batch).await.map_err(Error::from)
        }
        .await;
        let commit = match commit {
            Ok(commit) => commit,
            Err(error) => {
                return Err(abort_transitions(&mut transitions, error).await);
            }
        };
        lease.root = None;
        let id = self.authority.next_id()?;
        let previous_roots = self
            .authority
            .0
            .state
            .borrow()
            .instances
            .values()
            .map(|installed| installed.component)
            .collect::<Vec<_>>();
        let retired_roots = crate::ownership::covered_roots(
            &ownership,
            &previous_roots,
            &commit.displaced,
        );
        {
            let mut state = self.authority.0.state.borrow_mut();
            state.instances.retain(|_, installed| {
                !retired_roots.contains(&installed.component)
            });
            state.instances.insert(
                id,
                InstalledComponent::mounted(
                    app.clone(),
                    root,
                    graph
                        .providers
                        .iter()
                        .map(|(name, _)| name.clone())
                        .collect(),
                ),
            );
            state.candidates.remove(&candidate);
            state.revision += 1;
        }
        for old in crate::ownership::retirement_roots(
            &ownership,
            &retired_roots,
            &commit.displaced,
        ) {
            runtime.request_dispose(old)?;
        }
        for transition in &mut transitions {
            if let Err(error) = transition.finish().await {
                return Err(Error::Committed {
                    instance: id,
                    detail: error.to_string(),
                });
            }
        }
        Ok(id)
    }
}

/// 正常失败必须等旧权威恢复后再返回；Drop只负责调用者取消后的兜底回收
async fn transfer_or_abort(
    transitions: &mut [crate::authority::Transition],
    staging: View,
) -> Result<()> {
    for index in 0..transitions.len() {
        if let Err(error) = transitions[index].transfer(staging.clone()).await {
            return Err(abort_transitions(transitions, error).await);
        }
    }
    Ok(())
}

async fn abort_transitions(
    transitions: &mut [crate::authority::Transition],
    error: Error,
) -> Error {
    // 所有已冻结的权威都必须尝试恢复；一项失败不能跳过其他项的清理责任
    let mut failures = Vec::new();
    for transition in transitions {
        if let Err(recovery) = transition.abort().await {
            failures.push(format!("{}: {recovery}", transition.name));
        }
    }
    if failures.is_empty() {
        error
    } else {
        Error::Core(composition_core::Error::CleanupFailed(format!(
            "候选未提交：{error}；旧权威恢复失败：{}",
            failures.join("; ")
        )))
    }
}
