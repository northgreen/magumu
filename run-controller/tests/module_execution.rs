//! 内置/真实 DLL 的完整 Run、真实审批、报告、取消与卸载。
use composition_compat::{ComponentValue, ExportObject};
use composition_host::{Application, ComponentAssembly};
use composition_native::NativeLibrary;
use magumu_run_controller::{
    AgentSettings, Client, Command, Journal, Snapshot, TaskState, Tools,
    components::execution, module_capabilities::execution::host_provider,
    start_in_application,
};
use std::{collections::BTreeMap, path::Path, time::Duration};
#[path = "../../compat-native/tests/dynamic/fixture.rs"]
mod fixture;
#[path = "module_capabilities/external_probe.rs"]
mod probe;

#[test]
fn external_run_uses_real_actor_permission_events_and_cancellation() {
    let mut fixture = fixture::Fixture::new();
    assert!(fixture.directory().exists());
    let source = format!(
        "{}\n{}",
        include_str!("module_capabilities/external_probe.rs"),
        "fn module() -> composition_native::sdk::Module {\n\
        composition_native::sdk::Module::from_component::<ExternalProbe>()\n\
        }\ncomposition_native::export_async_module!(module);"
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let (path, _) = fixture.build_with_dependencies(
        "execution_v2",
        &source,
        &format!(
            "magumu_run_controller={{path={:?}}}\n\
            tokio={{version=\"1\",features=[\"rt\",\"sync\"]}}",
            root.join("run-controller")
        ),
    );
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async {
            exercise(None).await;
            for _ in 0..8 {
                // SAFETY: 固定宿主后晚编译的可信模块，无跨线程 Rust 对象。
                let library =
                    unsafe { NativeLibrary::open_isolated(&path, None).await }
                        .unwrap();
                let image = library.image_path().unwrap().to_owned();
                exercise(Some(&library)).await;
                library.drain().await.unwrap();
                assert_eq!(library.live_instances(), 0);
                assert!(library.try_close().is_ok());
                tokio::time::timeout(Duration::from_secs(5), async {
                    while image.exists() {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .unwrap();
                #[cfg(target_os = "linux")]
                assert!(
                    !std::fs::read_to_string("/proc/self/maps")
                        .unwrap()
                        .contains(image.to_str().unwrap())
                );
            }
        }));
}

async fn exercise(library: Option<&NativeLibrary>) {
    let directory = tempfile::tempdir().unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    let mut config = AgentSettings::demo();
    let role = config
        .roles
        .iter_mut()
        .find(|role| role.name == "reviewer")
        .unwrap();
    role.execute = true;
    role.tools = vec!["acp.bridge".into()];
    role.capabilities.clear();
    let client = start_in_application(
        app.clone(),
        config,
        BTreeMap::new(),
        Tools::in_application(app.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap()
    .client;
    client.snapshot().await.unwrap();
    let builtin =
        probe::ExternalProbe::prepare(probe::ExternalProbeInputs {}).unwrap();
    let mut module_service = None;
    let prepared = if let Some(library) = library {
        let native = library.clone();
        module_service = Some(
            app.provide(library.contract().clone(), move |owner, executor| {
                let native = native.clone();
                Box::pin(
                    async move { native.object_async(&executor, owner).await },
                )
            })
            .await
            .unwrap(),
        );
        let name = library.contract().interface.key();
        let scope = app
            .scope_root("prepare-external", vec![name.clone()])
            .await
            .unwrap();
        let root = scope.require(&name).await.unwrap();
        let prepared = app
            .prepare_component_module(
                root,
                scope.context(),
                probe::ExternalProbeInputs {}.into_value().unwrap(),
            )
            .await
            .unwrap();
        scope.close().await.unwrap();
        assert_eq!(prepared.dependencies(), builtin.dependencies());
        assert_eq!(prepared.contracts(), builtin.contracts());
        prepared
    } else {
        builtin
    };
    let component = app.install_prepared(prepared).await.unwrap();
    let name = probe::ExternalProbe::interface_id().key();
    let scope = app
        .scope_root("external-owner", vec![name.clone()])
        .await
        .unwrap();
    let factory = probe::ExternalProbeClient::new(
        scope.require(&name).await.unwrap(),
        scope.context(),
    )
    .unwrap();
    let provider = factory.provider().await.unwrap();
    execution::install(
        &app,
        BTreeMap::from([("fixture".into(), host_provider(provider))]),
    )
    .await
    .unwrap();
    let agent = client
        .command(Command::CreateExternalAgent {
            name: "真实外部Agent".into(),
            role: "reviewer".into(),
            backend: "fixture".into(),
            workspace: directory.path().into(),
        })
        .await
        .unwrap();

    let task = assign(&client, agent, "permission").await;
    let approval = wait(&client, |snapshot| {
        snapshot
            .interactions
            .values()
            .any(|interaction| interaction.task == task && !interaction.expired)
    })
    .await;
    let interaction = approval
        .interactions
        .values()
        .find(|interaction| interaction.task == task && !interaction.expired)
        .unwrap()
        .id;
    client
        .command(Command::Answer {
            interaction,
            answer: "allow".into(),
        })
        .await
        .unwrap();
    let completed = wait(&client, |snapshot| {
        snapshot.turns[&task].execution.state == TaskState::Completed
    })
    .await;
    let run = completed.execution(task).unwrap().attempts[0];
    assert!(completed.tasks.is_empty());
    assert!(completed.runs[&run].text.contains("permission:true"));
    assert!(
        completed.runs[&run].requests.is_empty(),
        "完整 Agent 执行不能伪造模型请求"
    );
    assert!(completed.tools.iter().any(
        |tool| tool.run == run && tool.state == "remote_reported:completed"
    ));

    let mut role = completed.roles["reviewer"].clone();
    role.tools.clear();
    client.command(Command::UpdateRole(role)).await.unwrap();
    let denied = assign(&client, agent, "denied").await;
    let completed = wait(&client, |snapshot| {
        snapshot.turns[&denied].execution.state == TaskState::Completed
    })
    .await;
    let denied_run = completed.execution(denied).unwrap().attempts[0];
    assert!(
        completed.runs[&denied_run]
            .text
            .contains("permission:false"),
        "实时撤销 bridge 后远端回调必须拒绝"
    );

    let cancelled = assign(&client, agent, "wait-cancel").await;
    wait(&client, |snapshot| {
        snapshot
            .execution(cancelled)
            .unwrap()
            .attempts
            .first()
            .is_some_and(|run| snapshot.runs[run].text.contains("wait-cancel"))
    })
    .await;
    client
        .command(Command::CancelCurrent { agent })
        .await
        .unwrap();
    wait(&client, |snapshot| {
        snapshot.agents[&agent].current.is_none()
    })
    .await;
    assert_eq!(
        client.snapshot().await.unwrap().turns[&cancelled]
            .execution
            .state,
        TaskState::Cancelled
    );

    let closing = assign(&client, agent, "wait-cancel").await;
    wait(&client, |snapshot| {
        snapshot
            .execution(closing)
            .unwrap()
            .attempts
            .first()
            .is_some_and(|run| snapshot.runs[run].text.contains("wait-cancel"))
    })
    .await;
    client.shutdown().await.unwrap();
    drop(factory);
    scope.close().await.unwrap();
    component.retire().await.unwrap();
    if let Some(service) = module_service {
        service.retire().await.unwrap();
    }
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
async fn assign(client: &Client, agent: u64, title: &str) -> u64 {
    client
        .command(Command::SendMessage {
            agent,
            text: title.into(),
            blocks: vec![],
        })
        .await
        .unwrap()
}
async fn wait(
    client: &Client,
    predicate: impl Fn(&Snapshot) -> bool,
) -> Snapshot {
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        let mut events = client.subscribe();
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if predicate(&snapshot) {
                return snapshot;
            }
            events.recv().await.unwrap();
        }
    })
    .await;
    match result {
        Ok(snapshot) => snapshot,
        Err(_) => {
            let snapshot = client.snapshot().await.unwrap();
            let runs = snapshot
                .runs
                .values()
                .map(|run| (run.id, &run.state, &run.error, &run.text))
                .collect::<Vec<_>>();
            panic!(
                "真实状态超时: runs={runs:?}; turns={:?}; interactions={:?}",
                snapshot.turns, snapshot.interactions
            );
        }
    }
}
