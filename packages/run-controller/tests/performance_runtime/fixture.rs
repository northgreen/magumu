//! 临时 SQLite、受管注册与无遗漏关闭。
use super::producer::{FileTool, FixedModel, PROOF, Shared, TOOL};
use super::report::{BenchResult, require};
use magumu_run_controller::*;
use serde_json::json;
use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::rc::Rc;
use std::time::Duration;

pub(super) struct Fixture {
    pub root: tempfile::TempDir,
    pub app: Application,
    pub client: Client,
    pub runtime: ActorClient,
    pub shared: Shared,
    pub agents: Vec<Id>,
    registration: Registration,
}

impl Fixture {
    pub async fn open(
        agents: usize,
        parallel: bool,
        cancelled: bool,
    ) -> BenchResult<Self> {
        let root = tempfile::tempdir().map_err(|e| e.to_string())?;
        std::fs::create_dir(root.path().join("workspace"))
            .map_err(|e| e.to_string())?;
        let app = Application::new();
        app.start().await.map_err(|e| e.to_string())?;
        let setup = Self::start(&root, &app, agents, parallel, cancelled).await;
        match setup {
            Ok((session, shared, registration, ids)) => Ok(Self {
                root,
                app,
                client: session.client,
                runtime: session.runtime,
                shared,
                agents: ids,
                registration,
            }),
            Err(error) => {
                app.shutdown().await.map_err(|e| e.to_string())?;
                Err(error)
            }
        }
    }

    async fn start(
        root: &tempfile::TempDir,
        app: &Application,
        agents: usize,
        parallel: bool,
        cancelled: bool,
    ) -> BenchResult<(StartedSession, Shared, Registration, Vec<Id>)> {
        let shared = Shared::new(agents);
        let tools = Tools::in_application(app.clone());
        let registration = tools
            .register(
                ToolSpec {
                    default_policy: None,
                    name: TOOL.into(),
                    description: "Read isolated performance proof".into(),
                    input: json!({
                        "type": "object", "required": ["call"],
                        "properties": {"call": {"type": "string"}},
                        "additionalProperties": false,
                    }),
                    output: json!({"type": "object"}),
                    permission: Permission::Read,
                    parallel,
                    generation: 0,
                },
                FileTool {
                    shared: shared.clone(),
                    cancelled,
                    parallel,
                },
            )
            .map_err(|e| e.to_string())?;
        let mut config = AgentSettings::demo();
        config.roles[0].tools = vec![TOOL.into()];
        config.max_agents = agents;
        config.max_per_model = None;
        config.context_limit = 128_000;
        config.output_reserve = 1024;
        config.resources.filesystem_floor_bytes = NonZeroU64::new(1).unwrap();
        config.resources.task_disk_bytes = NonZeroU64::new(1024).unwrap();
        config.resources.request_disk_max_bytes =
            config.resources.task_disk_bytes;
        config.resources.global_disk_bytes =
            NonZeroU64::new(1024 * agents as u64).unwrap();
        config.resources.validate().map_err(|e| e.to_string())?;
        let (journal, snapshot) = Journal::open(&root.path().join("journal"))
            .map_err(|e| e.to_string())?;
        let session = start_in_application(
            app.clone(),
            config,
            BTreeMap::from([(
                "fixed".into(),
                Rc::new(FixedModel {
                    shared: shared.clone(),
                    cancelled,
                }) as Rc<dyn Model>,
            )]),
            tools,
            journal,
            snapshot,
        )
        .map_err(|e| e.to_string())?;
        let ids = create_agents(
            &session.client,
            &root.path().join("workspace"),
            agents,
        )
        .await;
        match ids {
            Ok(ids) => Ok((session, shared, registration, ids)),
            Err(error) => {
                session.client.shutdown().await.map_err(|e| e.to_string())?;
                Err(error)
            }
        }
    }

    pub async fn close(self) -> BenchResult<Snapshot> {
        let client_closed = tokio::time::timeout(
            Duration::from_secs(30),
            self.client.shutdown(),
        )
        .await
        .map_err(|_| "shutdown.client: timeout".to_string())
        .and_then(|result| result.map_err(|e| e.to_string()));
        let app_closed =
            tokio::time::timeout(Duration::from_secs(30), self.app.shutdown())
                .await
                .map_err(|_| "shutdown.application: timeout".to_string())
                .and_then(|result| result.map_err(|e| e.to_string()));
        client_closed?;
        app_closed?;
        require(
            self.app.executor().live_endpoints() == 0,
            "all managed endpoints released",
        )?;
        drop(self.client);
        drop(self.runtime);
        drop(self.registration);
        drop(self.app);
        let (journal, snapshot) =
            Journal::open(&self.root.path().join("journal"))
                .map_err(|e| format!("journal.reopen: {e}"))?;
        require(
            snapshot.resources.values().all(|status| status.released),
            "all resource leases released in durable state",
        )?;
        drop(journal);
        Ok(snapshot)
    }
}

async fn create_agents(
    client: &Client,
    root: &std::path::Path,
    count: usize,
) -> BenchResult<Vec<Id>> {
    let mut agents = Vec::new();
    for index in 0..count {
        // The production serial-tool lock is scoped to a workspace.
        let workspace = root.join(format!("agent-{index}"));
        std::fs::create_dir(&workspace).map_err(|e| e.to_string())?;
        std::fs::write(workspace.join("proof.txt"), PROOF)
            .map_err(|e| e.to_string())?;
        let id = client
            .command(Command::CreateAgent {
                name: format!("performance-{index}"),
                role: "implementer".into(),
                model: "fixed".into(),
                workspace,
            })
            .await
            .map_err(|e| e.to_string())?;
        agents.push(id);
    }
    Ok(agents)
}
