//! Decide when a prepared model request should trigger automatic compression.
use crate::{Application, Error, Id, Result};
use composition_compat::{
    ExportObject, GuestContext, Requirement, component_interface,
};
use composition_core::{RealmId, View};
use composition_host::{InstalledComponent, Scope};

const INTERFACE: &str = "agent.automatic_compression/v1";

#[derive(composition_host::Component)]
struct AutomaticCompression {}

#[component_interface(
    namespace = "agent",
    name = "automatic_compression",
    version = 1
)]
impl AutomaticCompression {
    /// Trigger at the default budget threshold on fresh projections.
    pub fn should_compress(
        &self,
        tokens: usize,
        budget: usize,
        fresh_projection: bool,
    ) -> composition_compat::Result<bool> {
        Ok(fresh_projection && tokens as u128 * 5 > budget as u128 * 4)
    }
}

pub(crate) struct AgentCompression {
    owner: Scope,
    strategy: Option<InstalledComponent>,
}

impl AgentCompression {
    pub(crate) async fn mount(
        application: &Application,
        agent: Id,
        enabled: bool,
    ) -> Result<Self> {
        let interfaces = application.interfaces();
        interfaces
            .declare_contract(AutomaticCompression::contract())
            .map_err(bridge)?;
        let key = interfaces.service_key(INTERFACE).map_err(bridge)?;
        let view = View::default().isolate_service(key, RealmId::new());
        let owner = application
            .scope_view(format!("agent:{agent}:composition"), vec![], view)
            .await
            .map_err(bridge)?;
        let mut graph = Self {
            owner,
            strategy: None,
        };
        if let Err(error) = graph.set_enabled(enabled).await {
            graph.close().await?;
            return Err(error);
        }
        Ok(graph)
    }

    pub(crate) fn context(&self) -> GuestContext {
        self.owner.context()
    }

    pub(crate) async fn set_enabled(&mut self, enabled: bool) -> Result<()> {
        match (&self.strategy, enabled) {
            (None, true) => {
                self.strategy = Some(
                    self.owner
                        .application()
                        .install_in::<AutomaticCompression>(
                            &self.context(),
                            AutomaticCompressionInputs {},
                        )
                        .await
                        .map_err(bridge)?,
                );
            }
            (Some(strategy), false) => {
                strategy.retire().await.map_err(bridge)?;
                self.strategy = None;
            }
            _ => {}
        }
        Ok(())
    }

    pub(crate) async fn close(&self) -> Result<()> {
        self.owner.clone().close().await.map_err(bridge)
    }
}

/// An absent strategy leaves request admission and manual compression available.
pub(crate) async fn should_compress(
    application: &Application,
    owner: Option<&GuestContext>,
    tokens: usize,
    budget: usize,
    fresh_projection: bool,
) -> Result<bool> {
    let Some(owner) = owner else {
        return Ok(false);
    };
    let scope = application
        .scope_in_with_requirements(
            owner,
            "context.automatic_compression",
            vec![Requirement::optional(INTERFACE.to_owned())],
        )
        .await
        .map_err(bridge)?;
    let result = async {
        let context = scope.context();
        let Some(object) = context
            .require_optional_object(INTERFACE)
            .await
            .map_err(bridge)?
        else {
            return Ok(false);
        };
        let client =
            AutomaticCompressionClient::new(object, context).map_err(bridge)?;
        client
            .should_compress(tokens, budget, fresh_projection)
            .await
            .map_err(bridge)
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|decision| cleanup.map(|()| decision))
}

fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("自动压缩策略组件：{error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;
    use std::{collections::BTreeMap, rc::Rc};

    async fn decision(
        runtime: &crate::coordinator::ActorClient,
        agent: Id,
        tokens: usize,
        fresh: bool,
    ) -> bool {
        let seed = runtime.raw_inspection_seed(agent).await.unwrap();
        should_compress(
            &runtime.application(),
            seed.compression_context.as_ref(),
            tokens,
            100,
            fresh,
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn same_role_agents_restore_and_retire_compression_independently() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let start_with = |snapshot| {
                    let mut config = AgentSettings::demo();
                    config
                        .automatic_compression
                        .insert("compression-off".into(), false);
                    start(
                        config,
                        BTreeMap::from([(
                            "test".into(),
                            Rc::new(DemoModel) as Rc<dyn Model>,
                        )]),
                        Tools::default(),
                        Journal::memory(),
                        snapshot,
                    )
                    .unwrap()
                };
                let started = start_with(Snapshot::default());
                let mut agents = Vec::new();
                for name in ["compression-on", "compression-off"] {
                    agents.push(
                        started
                            .client
                            .command(Command::CreateAgent {
                                name: name.into(),
                                role: "reviewer".into(),
                                model: "test".into(),
                                workspace: root.path().into(),
                            })
                            .await
                            .unwrap(),
                    );
                }
                let [on, off] = [agents[0], agents[1]];
                assert!(decision(&started.runtime, on, 81, true).await);
                assert!(!decision(&started.runtime, off, 81, true).await);
                started
                    .client
                    .command(Command::SetAgentEnabled {
                        agent: off,
                        enabled: false,
                    })
                    .await
                    .unwrap();
                let snapshot = started.client.durable_snapshot().await.unwrap();
                started.client.shutdown().await.unwrap();

                let restored = start_with(snapshot);
                restored.runtime.wait_ready().await.unwrap();
                let app = restored.runtime.application();
                assert!(app.provider(INTERFACE).await.unwrap().is_none());
                assert!(decision(&restored.runtime, on, 81, true).await);
                assert!(!decision(&restored.runtime, on, 80, true).await);
                assert!(!decision(&restored.runtime, on, 81, false).await);
                assert!(!decision(&restored.runtime, off, 81, true).await);
                restored
                    .client
                    .command(Command::SetAgentEnabled {
                        agent: off,
                        enabled: true,
                    })
                    .await
                    .unwrap();
                assert!(!decision(&restored.runtime, off, 81, true).await);
                restored
                    .client
                    .command(Command::RestartAgent { agent: off })
                    .await
                    .unwrap();
                assert!(!decision(&restored.runtime, off, 81, true).await);
                restored
                    .client
                    .command(Command::SetAgentEnabled {
                        agent: on,
                        enabled: false,
                    })
                    .await
                    .unwrap();
                assert!(!decision(&restored.runtime, on, 81, true).await);
                assert!(!decision(&restored.runtime, off, 81, true).await);
                restored
                    .client
                    .command(Command::RestartAgent { agent: on })
                    .await
                    .unwrap();
                assert!(decision(&restored.runtime, on, 81, true).await);
                assert!(!decision(&restored.runtime, off, 81, true).await);
                restored
                    .client
                    .command(Command::DestroyAgent { agent: off })
                    .await
                    .unwrap();
                let owner_name = format!("agent:{off}:composition");
                assert!(
                    app.status()
                        .await
                        .unwrap()
                        .fibers
                        .iter()
                        .all(|fiber| fiber.name != owner_name)
                );
                assert!(decision(&restored.runtime, on, 81, true).await);
                restored.client.shutdown().await.unwrap();
            })
            .await;
    }
}
