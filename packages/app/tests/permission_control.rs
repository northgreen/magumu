//! 权限控制是真实core能力，describe与执行授予相互独立。
use magumu::configuration::ComponentConfig;
use magumu_run_controller::{components::policy::PermissionControlClient, *};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

#[tokio::test]
async fn trusted_control_owns_commands_and_describe_never_grants_policy_write()
{
    tokio::task::LocalSet::new().run_until(async {
        let dir = tempfile::tempdir().unwrap();
        let application = Application::new();
        let client = start_in_application(application.clone(), magumu_run_controller::AgentSettings::demo(), BTreeMap::from([("test".into(), Rc::new(ScriptedModel(RefCell::new(Default::default()))) as Rc<dyn Model>)]),
        Tools::default(), Journal::memory(), Snapshot::default()).map(|started| started.client).unwrap();
        let agent = client.command(Command::CreateAgent {
            name: "control".into(), role: "implementer".into(), model: "test".into(), workspace: dir.path().into(),
        }).await.unwrap();
        let interface = "agent.permission_control/v1";
        assert!(application.interfaces().describe(interface).is_ok());
        let ordinary = application.scope("ordinary", vec![]).await.unwrap();
        assert!(ordinary.require(interface).await.is_err());
        ordinary.close().await.unwrap();
        let scope = application.scope("trusted-user", vec![interface.into()]).await.unwrap();
        let control = PermissionControlClient::new(scope.require(interface).await.unwrap(), scope.context()).unwrap();
        let descriptors = control.commands().await.unwrap();
        assert_eq!(descriptors.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["/yolo", "/approve", "/permission"]);
        for descriptor in descriptors { descriptor.syntax.validate().unwrap(); }
        assert!(matches!(control.prepare("/yolo on".into(), Some(agent)).await.unwrap().unwrap(),
            Some(Command::SetYolo { scope: ApprovalScope::Agent(id), enabled: true }) if id == agent));
        control.execute("/permission set [{\"id\":\"stop\",\"tool\":\"fs.patch\",\"effect\":\"deny\"}]".into(), Some(agent))
            .await.unwrap().unwrap();
        let state = client.snapshot().await.unwrap();
        assert_eq!(state.approval.revision, 1);
        assert_eq!(state.approval.agents[&agent].permissions[0].id, "stop");
        let before = state.approval.revision;
        assert!(control.execute("/permission set [{\"id\":\"invalid\",\"tool\":\"fs.patch\",\"effect\":\"conditional_allow\"}]".into(), Some(agent))
            .await.unwrap().is_err());
        assert_eq!(client.snapshot().await.unwrap().approval.revision, before);
        scope.close().await.unwrap();
        client.shutdown().await.unwrap();
        application.shutdown().await.unwrap();
    }).await;
}
#[test]
fn ordinary_manifest_cannot_request_or_replace_permission_control() {
    for (target, requires) in [
        (
            serde_json::json!({"kind":"service","interface":"test.module/v1"}),
            vec!["agent.permission_control/v1"],
        ),
        (
            serde_json::json!({"kind":"service","interface":"agent.permission_control/v1"}),
            vec![],
        ),
    ] {
        let document = serde_json::json!({
            "name": "permissions", "backend": "lua", "path": "module.lua",
            "target": target, "requires": requires,
        });
        let component = ComponentConfig::parse(
            &document.to_string(),
            std::path::Path::new("/config"),
        )
        .unwrap();
        assert!(component.validate().is_err());
        assert!(component.validate_for_profile(true).is_ok());
    }
}
