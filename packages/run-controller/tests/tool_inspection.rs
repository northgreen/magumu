//! 经公共受管 API 检查目录及状态保持，模型调用计数应始终为零。
use magumu_run_controller::*;
use magumu_session_api::tool_inspection::*;
use serde_json::json;
use std::{cell::Cell, collections::BTreeMap, rc::Rc};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

struct ObservedModel(Rc<Cell<usize>>);
impl Model for ObservedModel {
    fn generate(
        &self,
        _: ModelRequest,
        _: mpsc::Sender<ModelEvent>,
        _: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        self.0.set(self.0.get() + 1);
        Box::pin(async { Err(Error::Cancelled) })
    }

    fn input_tokens(&self, _: &[Message], _: &[ToolSpec]) -> Result<usize> {
        self.0.set(self.0.get() + 1);
        Err(Error::Model("工具检查意外调用模型计数".into()))
    }

    fn estimate(&self, _: TokenInput) -> LocalFuture<Result<usize>> {
        self.0.set(self.0.get() + 1);
        Box::pin(async { Err(Error::Model("意外异步计数".into())) })
    }

    fn tokens(&self, _: &str) -> usize {
        self.0.set(self.0.get() + 1);
        0
    }
}

struct ObservedTool(Rc<Cell<usize>>);
impl Tool for ObservedTool {
    fn execute(
        &self,
        _: ToolContext,
        _: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        self.0.set(self.0.get() + 1);
        Box::pin(async { Ok(json!({})) })
    }
}

#[tokio::test]
async fn managed_tool_inspection_has_zero_model_calls_and_no_runtime_mutation()
{
    tokio::task::LocalSet::new().run_until(scenario()).await;
}

async fn scenario() {
    let root = tempfile::tempdir().unwrap();
    let calls = Rc::new(Cell::new(0));
    let executions = Rc::new(Cell::new(0));
    let tools = Tools::default();
    let mut registrations = Vec::new();
    for (name, permission) in [
        ("inspect.read", Permission::Read),
        ("inspect.write", Permission::Write),
    ] {
        registrations.push(
            tools
                .register(
                    ToolSpec {
                        default_policy: None,
                        name: name.into(),
                        description: "只读检查的观测工具".into(),
                        input: json!({"type":"object", "properties": {
                            "SchemaOnly": {"type":"string"}
                        }}),
                        output: json!({"type":"object"}),
                        generation: 0,
                        permission,
                        parallel: true,
                    },
                    ObservedTool(executions.clone()),
                )
                .unwrap(),
        );
    }
    let mut config = AgentSettings::demo();
    let role = config
        .roles
        .iter_mut()
        .find(|role| role.name == "reviewer")
        .unwrap();
    role.tools = vec!["inspect.read".into(), "inspect.write".into()];
    role.capabilities.clear();
    role.write = false;
    let client = start(
        config,
        BTreeMap::from([(
            "test".into(),
            Rc::new(ObservedModel(calls.clone())) as Rc<dyn Model>,
        )]),
        tools,
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap()
    .client;
    let agent = client
        .command(Command::CreateAgent {
            name: "tool-inspection".into(),
            role: "reviewer".into(),
            model: "test".into(),
            workspace: root.path().into(),
        })
        .await
        .unwrap();
    client.durable_snapshot().await.unwrap();
    let before = client.snapshot().await.unwrap();
    let all = client
        .inspect_tools(ToolInspectionRequest {
            agent,
            mode: ToolInspectionMode::All,
        })
        .await
        .unwrap();
    assert_eq!(all.agent, agent);
    assert_eq!(all.revision, before.sequence);
    assert_eq!(all.execution, None);
    assert_eq!(
        all.tools
            .iter()
            .find(|tool| tool.spec.name == "inspect.read")
            .unwrap()
            .spec
            .input["properties"]["SchemaOnly"]["type"],
        "string"
    );
    assert!(
        all.tools
            .iter()
            .find(|tool| tool.spec.name == "inspect.read")
            .unwrap()
            .enabled
    );
    assert!(
        !all.tools
            .iter()
            .find(|tool| tool.spec.name == "inspect.write")
            .unwrap()
            .enabled
    );
    assert!(
        all.groups
            .iter()
            .all(|group| { group.definition.name != "SchemaOnly" })
    );
    let enabled = client
        .inspect_tools(ToolInspectionRequest {
            agent,
            mode: ToolInspectionMode::default(),
        })
        .await
        .unwrap();
    assert!(enabled.tools.iter().all(|tool| tool.enabled));
    assert!(
        enabled
            .tools
            .iter()
            .any(|tool| tool.spec.name == "inspect.read")
    );
    assert!(matches!(
        client
            .inspect_tools(ToolInspectionRequest {
                agent: u64::MAX,
                mode: ToolInspectionMode::All,
            })
            .await,
        Err(Error::Unknown(_))
    ));
    assert_eq!(calls.get(), 0);
    let roles = client.inspect_roles(
        magumu_session_api::role_inspection::RoleInspectionRequest {
            agent,
            mode: magumu_session_api::role_inspection::RoleInspectionMode::All,
        },
    ).await.unwrap();
    assert_eq!(roles.revision, before.sequence);
    assert_eq!(roles.current_role, "reviewer");
    assert!(roles.roles.iter().any(|role| {
        role.name == "Object" && role.builtin && role.parent.is_none()
    }));
    let current = client
        .inspect_roles(
            magumu_session_api::role_inspection::RoleInspectionRequest {
                agent,
                mode: Default::default(),
            },
        )
        .await
        .unwrap();
    assert_eq!(current.roots, ["reviewer"]);
    assert!(matches!(
        client
            .inspect_roles(
                magumu_session_api::role_inspection::RoleInspectionRequest {
                    agent: u64::MAX,
                    mode: Default::default(),
                },
            )
            .await,
        Err(Error::Unknown(_))
    ));
    assert_eq!(calls.get(), 0);
    assert_eq!(executions.get(), 0);
    let after = client.snapshot().await.unwrap();
    let mut before = serde_json::to_value(before).unwrap();
    let mut after = serde_json::to_value(after).unwrap();
    before.as_object_mut().unwrap().remove("components");
    after.as_object_mut().unwrap().remove("components");
    assert_eq!(before, after);
    client.shutdown().await.unwrap();
}

#[test]
fn tool_inspection_public_and_runtime_contracts_match() {
    assert_eq!(
        components::role_inspection::contract()
            .fingerprint()
            .unwrap(),
        magumu_session_api::components::role_inspection::contract()
            .fingerprint()
            .unwrap(),
    );
    assert_eq!(
        components::tool_inspection::contract()
            .fingerprint()
            .unwrap(),
        magumu_session_api::components::tool_inspection::contract()
            .fingerprint()
            .unwrap()
    );
    assert_ne!(
        components::tool_inspection::INTERFACE,
        components::inspection::INTERFACE
    );
}
