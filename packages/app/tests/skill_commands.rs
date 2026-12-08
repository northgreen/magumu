//! 真实 core 命令目录验证代次、候选、显式入口及生命周期回收。
use magumu::sources::{
    ProjectScope,
    skills::{self, Settings, SkillCatalog},
};
use magumu_run_controller::*;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, command_registry as registry},
};
use std::{collections::BTreeMap, fs, rc::Rc};

#[tokio::test(flavor = "current_thread")]
async fn reload_retracts_aliases_and_stale_invocations_without_creating_a_run()
{
    tokio::task::LocalSet::new().run_until(scenario()).await;
}
async fn scenario() {
    let temporary = tempfile::tempdir().unwrap();
    let project = temporary.path().join("project");
    fs::create_dir_all(&project).unwrap();
    let global = temporary.path().join("global");
    let path = global.join("skills/a/SKILL.md");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        &path,
        "---\nname: alpha\ndescription: alpha metadata\n---\nPRIVATE_BODY",
    )
    .unwrap();
    let catalog = SkillCatalog::open(
        global,
        ProjectScope::discover(&project, &project, false).unwrap(),
        Settings::default(),
    )
    .unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    skills::service::install(&app, catalog.clone())
        .await
        .unwrap();
    let client = start_in_application(
        app.clone(),
        magumu_run_controller::AgentSettings::demo(),
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        Tools::in_application(app.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .map(|started| started.client)
    .unwrap();
    let agent = client
        .command(Command::CreateAgent {
            name: "test".into(),
            role: "reviewer".into(),
            model: "demo".into(),
            workspace: project,
        })
        .await
        .unwrap();
    let desktop = DesktopSession::mount(&client, Bindings::default())
        .await
        .unwrap();
    skills::commands::install(&app, &desktop.owner_context(), client.clone())
        .await
        .unwrap();
    let scope = app
        .scope_root(
            "test.skills",
            vec![registry::INTERFACE.into(), "ui.command_control/v3".into()],
        )
        .await
        .unwrap();
    let directory = registry::CommandDirectoryClient::new(
        scope.require(registry::INTERFACE).await.unwrap(),
        scope.context(),
    )
    .unwrap();
    let control = registry::CommandControlClient::new(
        scope.require("ui.command_control/v3").await.unwrap(),
        scope.context(),
    )
    .unwrap();
    let commands = directory.snapshot().await.unwrap();
    let base = commands.iter().find(|spec| spec.name == "/skill").unwrap();
    assert!(
        base.syntax
            .parse("/skill use alpha missing-delimiter")
            .is_err()
    );
    assert!(base.syntax.parse("/skill use alpha --  'literal").is_ok());
    let alias = commands
        .iter()
        .find(|spec| spec.name == "/skill:alpha")
        .unwrap();
    let request = |text: &str, generation| registry::Invocation {
        text: text.into(),
        generation,
        agent: Some(agent),
        window: None,
        buffer: None,
    };
    let values = directory
        .complete(registry::CompleteRequest {
            text: "/skill use a".into(),
            cursor: 12,
            generation: base.generation,
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(values.len(), 1);
    assert_eq!(values[0].value, "alpha");
    assert_eq!(values[0].revision, 1);
    assert!(!values[0].description.contains("PRIVATE_BODY"));
    for text in ["/skill list", "/skill show alpha"] {
        assert!(matches!(
            control
                .execute(request(text, base.generation))
                .await
                .unwrap()
                .unwrap(),
            registry::Execution::Notice(_)
        ));
    }
    assert!(client.snapshot().await.unwrap().runs.is_empty());
    let output = control
        .execute(request(
            "/skill use alpha --  --literal 'x y'  ",
            base.generation,
        ))
        .await
        .unwrap()
        .unwrap();
    let registry::Execution::UserText(body) = output else {
        panic!("预期用户数据");
    };
    assert!(body.contains("PRIVATE_BODY"));
    assert!(body.contains(" --literal 'x y'  "));
    catalog.reload().unwrap();
    assert!(matches!(
        control
            .execute(request("/skill:alpha old", alias.generation))
            .await
            .unwrap(),
        Err(Error::InvalidTransition(_))
    ));
    let new_values = directory
        .complete(registry::CompleteRequest {
            text: "/skill use a".into(),
            cursor: 12,
            generation: base.generation,
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(new_values[0].revision, 2);
    fs::remove_file(&path).unwrap();
    control
        .execute(request("/skill reload", base.generation))
        .await
        .unwrap()
        .unwrap();
    assert!(
        !directory
            .snapshot()
            .await
            .unwrap()
            .iter()
            .any(|spec| spec.name == "/skill:alpha")
    );
    assert!(
        control
            .execute(request("/skill:alpha old", alias.generation))
            .await
            .unwrap()
            .is_err()
    );
    assert!(client.snapshot().await.unwrap().tasks.is_empty());
    scope.close().await.unwrap();
    desktop.close().await.unwrap();
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
