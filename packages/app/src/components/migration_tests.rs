//! 运行中的Coordinator/Desktop门面替换：连续状态、显式迁移与无模型/工具重放
use super::*;
use composition_compat::Shape;
use composition_compat::assembly::{AssemblyDefinition, AssemblyFactory};
use std::cell::Cell;

struct CountModel(Rc<Cell<usize>>);
fn business(snapshot: Snapshot) -> serde_json::Value {
    let mut value = serde_json::to_value(snapshot).unwrap();
    // 组件图是实时诊断投影；替换的目的就是改变图，其余业务字段逐项保持
    value.as_object_mut().unwrap().remove("components");
    value
}
impl Model for CountModel {
    fn generate(
        &self,
        _: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        _: tokio_util::sync::CancellationToken,
    ) -> magumu_run_controller::LocalFuture<Result<()>> {
        self.0.set(self.0.get() + 1);
        Box::pin(async move {
            events
                .send(ModelEvent::Text("STATE_BEFORE_MIGRATION".into()))
                .await
                .map_err(|_| Error::Interrupted)?;
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Interrupted)
        })
    }
}

fn source(name: &str, services: &[Contract], fail_import: bool) -> String {
    let keys = services
        .iter()
        .map(|service| format!("'{}'", service.interface.key()))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        r#"return function(ctx)
        local state=ctx:capability('authority:{name}')
        local imported=nil
        local objects={{}}
        for _, interface in ipairs({{{keys}}}) do
            local handlers={{}}
            for method, _ in pairs(ctx:describe(interface).methods) do
                local selected=method
                handlers[method]=function(args)
                    assert(imported, 'state must be imported before first operation')
                    local service=imported.services[interface]
                    return service[selected](service, unpack(args))
                end
            end
            objects[#objects+1]=ctx:object(ctx:describe(interface),handlers)
        end
        local protocol='composition.authority_{name}/v1'
        local handlers={{}}
        for method, _ in pairs(ctx:describe(protocol).methods) do
            local selected=method
            handlers[method]=function(args)
                return state[selected](state,unpack(args))
            end
        end
        handlers.import_state=function(args)
            {failure}
            local accepted=state:import_state(args[1])
            imported=args[1]
            return accepted
        end
        objects[#objects+1]=ctx:object(ctx:describe(protocol),handlers)
        return objects
    end"#,
        failure = if fail_import {
            "error('intentional_state_import_failure')"
        } else {
            ""
        }
    )
}

fn manifest(
    name: &str,
    services: Vec<Contract>,
    fail_import: bool,
) -> serde_json::Value {
    let script = source(name, &services, fail_import);
    let mut provides = services;
    provides.push(composition_host::authority::Authority::contract(name));
    let definition = AssemblyDefinition {
        name: format!("{name}-replacement"),
        factory: AssemblyFactory {
            backend: "lua".into(),
            version: 2,
            source: script,
            backend_options: composition_compat::Data::Map(BTreeMap::new()),
            limits: composition_compat::language::Limits::tool(),
        },
        input: Shape::Null,
        types: BTreeMap::new(),
        requires: vec![],
        provides,
        children: vec![],
    };
    serde_json::json!({
        "name": format!("{name}-authority"), "backend":"lua", "backend_version":2,
        "path":"unused", "target": {"kind":"assembly", "definition":definition,
        "inputs":null, "ui":name=="desktop"},
    })
}

#[tokio::test]
async fn coordinator_and_desktop_migrate_live_state_and_reject_bad_import_without_replay()
 {
    tokio::task::LocalSet::new()
        .run_until(check_migration())
        .await;
}
async fn check_migration() {
    let app = Application::new();
    test_language::install(&app).await;
    let calls = Rc::new(Cell::new(0));
    let tools = Tools::in_application(app.clone());
    let client = start_in_application(
        app.clone(),
        magumu_run_controller::AgentSettings::demo(),
        BTreeMap::from([(
            "demo".into(),
            Rc::new(CountModel(calls.clone())) as Rc<dyn Model>,
        )]),
        tools.clone(),
        Journal::memory(),
        Snapshot::default(),
    )
    .map(|started| started.client)
    .unwrap();
    let manager = Manager::install(app.clone(), tools).await.unwrap();
    let directory = tempfile::tempdir().unwrap();
    manager
        .set_trust_file(directory.path().join("trust.json"))
        .unwrap();
    let agent = client
        .command(Command::CreateAgent {
            name: "migration".into(),
            role: "reviewer".into(),
            model: "demo".into(),
            workspace: directory.path().into(),
        })
        .await
        .unwrap();
    let turn = client
        .command(Command::SendMessage {
            agent,
            text: "single actual Run".into(),
            blocks: vec![],
        })
        .await
        .unwrap();
    let before =
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let snapshot = client.snapshot().await.unwrap();
                let execution = &snapshot.turns[&turn].execution;
                assert!(
                    !matches!(
                        execution.state,
                        TaskState::Failed | TaskState::Interrupted
                    ),
                    "migration turn failed: {:?}",
                    execution.error
                );
                if execution.state == TaskState::Completed {
                    break snapshot;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    assert_eq!(calls.get(), 1);
    assert!(before.tasks.is_empty());
    assert_eq!(
        before.execution_subject(turn),
        Some(magumu_run_controller::ExecutionSubject::ConversationTurn(
            turn
        ))
    );
    let engine = app
        .provider("agent.coordinator_engine/v6")
        .await
        .unwrap()
        .unwrap();
    let desktop = magumu_tui::components::DesktopSession::mount(
        &client,
        magumu_tui::Bindings::default(),
    )
    .await
    .unwrap();
    manager.set_ui(desktop.owner_context());
    desktop
        .dispatch(magumu_tui::components::InputAction::Paste(
            "MIGRATION_DRAFT".into(),
        ))
        .await
        .unwrap();
    desktop
        .dispatch(magumu_tui::components::InputAction::Invoke {
            action: "ui.window.vsplit".into(),
            args: serde_json::Value::Null,
        })
        .await
        .unwrap();
    let layout = desktop.inspect().await.unwrap();

    let coordinator = directory.path().join("coordinator.json");
    std::fs::write(
        &coordinator,
        manifest(
            "coordinator",
            vec![magumu_run_controller::components::coordinator::contract()],
            true,
        )
        .to_string(),
    )
    .unwrap();
    manager.approve_full_product(&coordinator).await.unwrap();
    let old = app.provider("agent.coordinator/v7").await.unwrap().unwrap();
    assert!(manager.load_file(&coordinator).await.is_err());
    assert_eq!(
        app.provider("agent.coordinator/v7").await.unwrap().unwrap(),
        old
    );
    assert_eq!(
        business(client.snapshot().await.unwrap()),
        business(before.clone())
    );
    std::fs::write(
        &coordinator,
        manifest(
            "coordinator",
            vec![magumu_run_controller::components::coordinator::contract()],
            false,
        )
        .to_string(),
    )
    .unwrap();
    manager.load_file(&coordinator).await.unwrap();
    // Manager已释放迁移观察者，保存的状态输入仍须有真实活跃caller。
    assert_eq!(import_scopes(&app).await, 1);
    assert_ne!(
        app.provider("agent.coordinator/v7").await.unwrap().unwrap(),
        old
    );
    assert_eq!(
        app.provider("agent.coordinator_engine/v6")
            .await
            .unwrap()
            .unwrap(),
        engine
    );
    assert_eq!(
        business(client.snapshot().await.unwrap()),
        business(before.clone())
    );

    let desktop_path = directory.path().join("desktop.json");
    let contracts = vec![
        app.interfaces().describe("ui.desktop/v4").unwrap(),
        app.interfaces().describe("ui.desktop_control/v3").unwrap(),
        app.interfaces().describe("ui.image_import/v1").unwrap(),
        app.interfaces().describe("ui.group_control/v1").unwrap(),
        app.interfaces().describe("ui.notify/v1").unwrap(),
    ];
    std::fs::write(
        &desktop_path,
        manifest("desktop", contracts, false).to_string(),
    )
    .unwrap();
    manager.approve_full_product(&desktop_path).await.unwrap();
    let old_desktop = app.provider("ui.desktop/v4").await.unwrap().unwrap();
    manager.load_file(&desktop_path).await.unwrap();
    assert_eq!(import_scopes(&app).await, 2);
    assert_ne!(
        app.provider("ui.desktop/v4").await.unwrap().unwrap(),
        old_desktop
    );
    let after = desktop.inspect().await.unwrap();
    assert_eq!(
        serde_json::to_value(&after.windows).unwrap(),
        serde_json::to_value(layout.windows).unwrap()
    );
    assert_eq!(
        serde_json::to_value(after.tabs).unwrap(),
        serde_json::to_value(layout.tabs).unwrap()
    );
    assert_eq!(after.focused, layout.focused);
    assert_eq!(calls.get(), 1);
    assert_eq!(client.snapshot().await.unwrap().runs.len(), 1);
    assert!(client.snapshot().await.unwrap().tools.is_empty());
    // 撤权后可信宿主恢复同一状态的原生门面，任务和模型调用不能重放
    manager
        .revoke_full_product("desktop-authority")
        .await
        .unwrap();
    let restored = desktop.inspect().await.unwrap();
    assert_eq!(
        serde_json::to_value(restored.windows).unwrap(),
        serde_json::to_value(after.windows).unwrap()
    );
    desktop
        .dispatch(magumu_tui::components::InputAction::Paste(
            "AFTER_REVOKE".into(),
        ))
        .await
        .unwrap();
    trust::TrustStore::open(directory.path().join("trust.json"))
        .unwrap()
        .revoke("coordinator-authority")
        .unwrap();
    assert_eq!(
        app.provider("agent.coordinator_engine/v6")
            .await
            .unwrap()
            .unwrap(),
        engine
    );
    assert_eq!(business(client.snapshot().await.unwrap()), business(before));
    assert_eq!(calls.get(), 1);
    desktop.close().await.unwrap();
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

async fn import_scopes(app: &Application) -> usize {
    app.status()
        .await
        .unwrap()
        .fibers
        .iter()
        .filter(|fiber| {
            fiber.name == "authority.candidate-inputs"
                && fiber.state == composition_core::FiberState::Active
        })
        .count()
}
