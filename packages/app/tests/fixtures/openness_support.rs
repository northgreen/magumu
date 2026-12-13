use composition_compat::{
    ComponentValue, Contract, Data, ExportObject, Shape, Value,
    assembly::{AssemblyDefinition, AssemblyFactory},
    component_interface, language,
};
use composition_host::{
    Application, Component,
    graph::{GraphAuthority, GraphControlClient},
};
use magumu_context::PromptInstructionsExt;
use magumu_run_controller::{Command, Journal, Snapshot, Tools};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

pub fn definition(
    name: &str,
    source: &str,
    provides: Vec<Contract>,
) -> AssemblyDefinition {
    AssemblyDefinition {
        name: name.into(),
        factory: AssemblyFactory {
            backend: "lua".into(),
            version: 2,
            source: source.into(),
            backend_options: Data::Map(BTreeMap::new()),
            limits: language::Limits::tool(),
        },
        input: Shape::Dynamic,
        types: BTreeMap::new(),
        requires: vec![],
        provides,
        children: vec![],
    }
}
pub fn migration_inputs(
    version: &str,
    fail_import: bool,
    service: &str,
) -> Value {
    Value::Map(
        BTreeMap::from([
            ("authority".into(), Value::String("late_scheduler".into())),
            ("version".into(), Value::String(version.into())),
            ("fail_import".into(), Value::Bool(fail_import)),
            (
                "services".into(),
                Value::List(vec![Value::String(service.into())]),
            ),
        ])
        .into(),
    )
}
pub async fn assert_drained(app: &Application, instance: u64) {
    app.request_shutdown();
    let before = app.status().await.unwrap();
    for root in before.fibers.iter().filter(|fiber| fiber.parent.is_none()) {
        app.retire(root.id).await.unwrap();
    }
    let snapshot = app.status().await.unwrap();
    assert!(
        snapshot.fibers.is_empty(),
        "所有scope、组件和代码owner均应移除：{snapshot:?}"
    );
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
    eprintln!(
        "OPENNESS instance={instance} scopes=0 endpoints=0 code_owners=0"
    );
}

#[derive(Component)]
struct Audit {
    #[input]
    hits: Rc<RefCell<BTreeMap<String, u64>>>,
}
#[component_interface(namespace = "test", name = "openness_audit", version = 1)]
impl Audit {
    pub fn hit(&self, name: String) -> composition_compat::Result<u64> {
        let mut counts = self.hits.borrow_mut();
        let count = counts.entry(name).or_default();
        *count += 1;
        Ok(*count)
    }
}

struct CallbackProbe;
#[component_interface(
    namespace = "plugin",
    name = "callback_probe",
    version = 1
)]
impl CallbackProbe {
    pub fn capture(&self) -> composition_compat::Result<Value> {
        // 仅定义跨语言契约；测试中的实际实现由外部Lua提供
        Ok(Value::Null)
    }
}

pub async fn check_product_contracts() {
    let app = Application::new();
    super::test_language::install(&app).await;
    let tools = Tools::in_application(app.clone());
    let client = magumu_run_controller::start_in_application(
        app.clone(),
        magumu_run_controller::AgentSettings::demo(),
        BTreeMap::from([(
            "demo".into(),
            Rc::new(magumu_run_controller::DemoModel)
                as Rc<dyn magumu_run_controller::Model>,
        )]),
        tools,
        Journal::memory(),
        Snapshot::default(),
    )
    .map(|started| started.client)
    .unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let agent = client
        .command(Command::CreateAgent {
            name: "openness-local".into(),
            role: "reviewer".into(),
            model: "demo".into(),
            workspace: workspace.path().into(),
        })
        .await
        .unwrap();
    let before = client.snapshot().await.unwrap();
    let session = before.sessions[&before.agents[&agent].session].clone();
    let hits = Rc::new(RefCell::new(BTreeMap::new()));
    app.install::<Audit>(AuditInputs { hits: hits.clone() })
        .await
        .unwrap();
    let owner = app
        .scope_root("trusted-product-code", vec![])
        .await
        .unwrap();
    // 完整原生ContextService在稳定owner上提供基线；Lua只装饰，不复制恢复实现
    let baseline =
        magumu_run_controller::components::context::ContextService::contract_at(
            composition_compat::InterfaceId {
                namespace: "test".into(),
                name: "context_baseline".into(),
                major: 3,
            },
        );
    let baseline_id = baseline.interface.clone();
    let baseline_app = app.clone();
    app.provide(baseline.clone(), move |owner, executor| {
        let source = Rc::new(
            magumu_run_controller::components::context::ContextService::new(
                baseline_app.clone(),
            ),
        );
        let identity = baseline_id.clone();
        Box::pin(async move {
            source.export_owned(&executor, owner.core_owner(), identity)
        })
    })
    .await
    .unwrap();
    let issuer = GraphAuthority::new(app.clone());
    let grant = issuer.approve_graph_control(owner.context()).unwrap();
    let graph =
        GraphControlClient::new(grant.control.object, owner.context()).unwrap();
    let provides = vec![
        magumu_run_controller::components::policy::contract(),
        magumu_run_controller::components::context::contract(),
        magumu_tui::components::theme_provider::contract(),
        CallbackProbe::contract(),
    ];
    let mut old = BTreeMap::new();
    let control_name =
        magumu_run_controller::components::policy::PermissionControl::contract(
        )
        .interface
        .key();
    let original_control = app.provider(&control_name).await.unwrap();
    assert!(original_control.is_some());
    for contract in &provides {
        let name = contract.interface.key();
        old.insert(name.clone(), app.provider(&name).await.ok().flatten());
    }
    let mut definition = definition(
        "actual-products",
        include_str!("openness_products.lua"),
        provides.clone(),
    );
    definition.requires = vec![Audit::contract().into(), baseline.into()];
    let revision = graph.define(0, definition).await.unwrap().unwrap();
    let candidate = graph
        .prepare(revision, "actual-products".into(), Value::Null)
        .await
        .unwrap()
        .unwrap();
    let instance = graph.replace(revision, candidate).await.unwrap().unwrap();
    assert_eq!(app.provider(&control_name).await.unwrap(), original_control);
    for (name, previous) in old {
        assert_ne!(app.provider(&name).await.unwrap(), previous, "{name}");
    }
    let caller = app
        .scope_root(
            "product-observer",
            provides
                .iter()
                .map(|contract| contract.interface.key())
                .collect(),
        )
        .await
        .unwrap();
    let context = caller.context();
    let source = context
        .require_object(magumu_run_controller::components::context::INTERFACE)
        .await
        .unwrap();
    let context_client =
        magumu_run_controller::components::context::ContextServiceClient::new(
            source,
            context.clone(),
        )
        .unwrap();
    let found = context_client
        .search(magumu_run_controller::components::context::HistorySearch {
            session,
            query: "no-hidden-network".into(),
            limit: 5,
        })
        .await
        .unwrap();
    assert!(found.is_empty());
    let projected = context_client
        .project(magumu_run_controller::components::context::Projection {
            role: None,
            workspace: workspace.path().to_path_buf().into(),
            session: before.sessions[&before.agents[&agent].session].clone(),
            builder: magumu_run_controller::ContextBuilder {
                limit: 32000,
                output_reserve: 1000,
                margin: 512,
            },
            system: magumu_run_controller::PromptInstructions::for_role(
                &before.roles["reviewer"],
            ),
            live: "LUA_RUNTIME_DATA".into(),
            tools: vec![],
            model: "demo".into(),
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        projected.messages[0]
            .content
            .matches("# 公共运行规范")
            .count(),
        1,
    );
    assert!(projected.messages[0].content.contains("# 只读审查者"));
    assert!(!projected.messages[0].content.contains("LUA_RUNTIME_DATA"));
    assert!(
        projected
            .messages
            .last()
            .unwrap()
            .content
            .contains("LUA_RUNTIME_DATA")
    );
    let policy = context.require_object("agent.policy/v3").await.unwrap();
    let request = magumu_run_controller::components::policy::Request {
        run: 0,
        spec: magumu_run_controller::ToolSpec {
            default_policy: None,
            name: "local-read".into(),
            description: "本地协议探针".into(),
            input: serde_json::json!({}),
            output: serde_json::json!({}),
            generation: 1,
            permission: magumu_run_controller::Permission::Read,
            parallel: false,
        },
        call: magumu_run_controller::ToolCall {
            id: "openness".into(),
            name: "local-read".into(),
            arguments: serde_json::json!({}),
        },
        approved: false,
    };
    let result = policy
        .invoke(&context, "authorize", vec![request.into_value().unwrap()])
        .await
        .unwrap();
    let result = <magumu_run_controller::Result<
        magumu_run_controller::components::policy::AuthorizationReply,
    >>::from_value(result)
    .unwrap()
    .unwrap();
    assert!(matches!(
        result,
        magumu_run_controller::components::policy::AuthorizationReply::Allowed
    ));
    let theme = context
        .require_object("ui.theme_provider/v2")
        .await
        .unwrap();
    let theme = magumu_tui::scene::highlight::Theme::from_value(
        theme.invoke(&context, "snapshot", vec![]).await.unwrap(),
    )
    .unwrap();
    assert_eq!(theme.palette["audit"], "#123456");
    for name in [
        "context.search",
        "context.project",
        "policy.authorize",
        "theme.snapshot",
    ] {
        assert!(hits.borrow().get(name).copied().unwrap_or(0) >= 1, "{name}");
    }
    // 重新查询Coordinator仍持有原会话；未执行任何模型或工具，所有调用均为本地
    assert!(
        client
            .snapshot()
            .await
            .unwrap()
            .sessions
            .contains_key(&before.agents[&agent].session)
    );
    let callback_source = context
        .require_object("plugin.callback_probe/v1")
        .await
        .unwrap();
    let callback = callback_source
        .invoke(&context, "capture", vec![])
        .await
        .unwrap()
        .handle()
        .unwrap()
        .clone();
    assert_eq!(
        context
            .invoke(callback.clone(), Value::Null)
            .await
            .unwrap()
            .string()
            .unwrap(),
        "saved-callback"
    );
    issuer.revoke(grant.id).unwrap();
    let revoked = context.invoke(callback, Value::Null).await;
    assert!(
        matches!(revoked, Err(composition_compat::Error::CapabilityRevoked)),
        "撤权回调必须保留明确错误类型：{revoked:?}"
    );
    assert_eq!(
        hits.borrow()["callback.invoke"],
        1,
        "撤权后不能执行已持有回调正文"
    );
    drop(callback_source);
    drop(context_client);
    drop(policy);
    drop(context);
    caller.close().await.unwrap();
    drop(graph);
    drop(issuer);
    drop(client);
    assert_drained(&app, instance).await;
}
