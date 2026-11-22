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
    pub(super) async fn replace(&self, expected_revision: u64, candidate: u64) -> Result<u64> {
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
        let definition = graph
            .graph
            .assembly(app, directory)?
            .component(app.executor(), app.interfaces())?;
        let realm = RealmId::new();
        let mut staging = View::default();
        for (name, _) in &graph.providers {
            staging = staging.isolate_service(app.interfaces().service_key(name)?, realm);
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
            let binding = runtime
                .provider(key, staging.clone())
                .await?
                .ok_or_else(|| Error::InvalidDefinition("候选没有发布声明服务".into()))?;
            batch.push(DiscoveryChange {
                key,
                expected: *expected,
                candidate: binding,
                view: View::default(),
            });
        }
        for transition in &mut transitions {
            transition.transfer(staging.clone()).await?;
        }
        let revision = runtime.discovery_revision().await?;
        self.check_revision(expected_revision)?;
        let commit = runtime.cutover(revision, batch).await?;
        lease.root = None;
        let id = self.authority.next_id()?;
        {
            let mut state = self.authority.0.state.borrow_mut();
            state
                .instances
                .retain(|_, installed| !commit.displaced.contains(&installed.component));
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
        for old in commit.displaced {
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
