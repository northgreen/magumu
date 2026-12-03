//! 真实短进程跨采样间隙的CPU终态累计与取消回收。
use super::*;
use crate::*;
use serde_json::json;
#[path = "../../../test-support/tool_provider.rs"]
mod tool_provider;

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "current_thread")]
async fn short_children_accumulate_terminal_cpu_without_periodic_sampling() {
    tokio::task::LocalSet::new()
        .run_until(short_children())
        .await;
}
#[cfg(target_os = "linux")]
async fn short_children() {
    let temporary = tempfile::tempdir().unwrap();
    let application = Application::new();
    tool_provider::install(&application, temporary.path()).await;
    application.start().await.unwrap();
    install(&application, ResourceSettings::default())
        .await
        .unwrap();
    let scope = application
        .scope("cpu-test", vec![INTERFACE.into()])
        .await
        .unwrap();
    let object = scope.require(INTERFACE).await.unwrap();
    let budget = ResourceBudgetClient::new(object, scope.context()).unwrap();
    let owner = Owner {
        project: "cpu".into(),
        workspace: temporary.path().to_path_buf().into(),
        agent: 1,
        task: 1,
        run: 1,
        lease: 1,
    };
    let resource = budget.open(owner).await.unwrap().unwrap();
    let resource =
        ResourceScopeClient::new(resource.object, scope.context()).unwrap();
    let tools = Tools::in_application(application.clone());
    let _registered = tools
        .builtins_with_attachments(AttachmentStore::new(
            temporary.path().join("attachments"),
        ))
        .unwrap();
    let spec = tools
        .snapshot()
        .into_iter()
        .find(|spec| spec.name == "process.exec")
        .unwrap();
    let mut previous = 0;
    for _ in 0..2 {
        let (progress, _receiver) = tokio::sync::mpsc::channel(16);
        let context = ToolContext {
            subject: crate::ExecutionSubject::Task(1),
            agent: 1,
            task: 1,
            run: 1,
            workspace: temporary.path().into(),
            cancel: Default::default(),
            progress,
        };
        tools
            .execute(
                &spec,
                context,
                json!({
                    "program": "python3",
                    "args": ["-c", concat!(
                        "import time\ns=time.process_time()\n",
                        "while time.process_time()-s < .08: pass",
                    )],
                }),
            )
            .await
            .unwrap();
        let status = resource.status().await.unwrap().unwrap();
        let cpu = status.process.completed_child_cpu_ms.unwrap();
        assert!(cpu >= previous + 70, "实际终态CPU必须累计而非取最大值");
        assert!(status.process.child_cpu_complete);
        assert_eq!(status.process.child_tree_cpu_ms, Some(cpu));
        previous = cpu;
    }
    resource.release().await.unwrap().unwrap();
    scope.close().await.unwrap();
    application.shutdown().await.unwrap();
    assert_eq!(application.executor().live_endpoints(), 0);
}
