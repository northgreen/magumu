//! 真实 Journal 恢复后，父角色放宽仍保留已冻结的字段拒绝。
use super::*;

fn complete() -> Vec<ModelEvent> {
    vec![
        ModelEvent::Call(ToolCall {
            id: "complete-explicit-task".into(),
            name: "task_complete".into(),
            arguments: json!({"summary": "冻结权限验收完成"}),
        }),
        ModelEvent::Finished,
    ]
}

#[tokio::test]
async fn restored_ceiling_keeps_role_denial_after_live_parent_relaxes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("a"), "before").unwrap();
            let path = dir.path().join("journal.jsonl");
            let mut config = AgentSettings::demo();
            config.roles[0].confirm_write = false;
            let mut child_role = config.roles[0].clone();
            child_role.name = "child".into();
            config.roles.push(child_role);
            config.roles[0].permissions = vec![deny("fs.patch")];
            let (journal, snapshot) = Journal::open(&path).unwrap();
            let client = start(
                config.clone(),
                BTreeMap::from([(
                    "test".into(),
                    Rc::new(ScriptedModel(RefCell::new(VecDeque::from([Ok(
                        complete(),
                    )])))) as Rc<dyn Model>,
                )]),
                Tools::default(),
                journal,
                snapshot,
            )
            .unwrap();
            let parent = create(&client, dir.path()).await;
            let parent_task = client
                .command(Command::CreateTask {
                    title: "父级冻结权限".into(),
                    acceptance: "保留委派上限".into(),
                    parent: None,
                    dependencies: vec![],
                })
                .await
                .unwrap();
            client
                .command(Command::Assign {
                    task: parent_task,
                    agent: parent,
                    revision: 0,
                })
                .await
                .unwrap();
            wait(&client, |s| {
                s.tasks[&parent_task].state == TaskState::AwaitingReview
            })
            .await;
            let task = client
                .command(Command::CreateTask {
                    title: "恢复冻结角色规则".into(),
                    acceptance: "无磁盘写入".into(),
                    parent: Some(parent_task),
                    dependencies: vec![],
                })
                .await
                .unwrap();
            client.shutdown().await.unwrap();

            // 检查点保存完整 ceiling，启动配置更新只替换实时角色。
            let (journal, snapshot) = Journal::open(&path).unwrap();
            assert_eq!(
                snapshot.tasks[&task].ceiling.as_ref().unwrap().permissions,
                config.roles[0].permissions
            );
            config.roles[0].permissions.clear();
            let tools = Tools::default();
            let _registrations = tools.builtins().unwrap();
            let client = start(
                config,
                BTreeMap::from([(
                    "test".into(),
                    Rc::new(ScriptedModel(RefCell::new(VecDeque::from([
                        Ok(vec![
                            ModelEvent::Call(patch()),
                            ModelEvent::Finished,
                        ]),
                        Ok(complete()),
                    ])))) as Rc<dyn Model>,
                )]),
                tools,
                journal,
                snapshot,
            )
            .unwrap();
            let child = client
                .command(Command::CreateAgent {
                    name: "child".into(),
                    role: "child".into(),
                    model: "test".into(),
                    workspace: dir.path().into(),
                })
                .await
                .unwrap();
            client
                .command(Command::SetYolo {
                    scope: ApprovalScope::Workspace,
                    enabled: true,
                })
                .await
                .unwrap();
            client
                .command(Command::Assign {
                    task,
                    agent: child,
                    revision: 0,
                })
                .await
                .unwrap();
            let state = wait(&client, |s| {
                s.tasks[&task].state == TaskState::AwaitingReview
            })
            .await;
            assert_eq!(
                std::fs::read_to_string(dir.path().join("a")).unwrap(),
                "before"
            );
            let failure =
                state.tools.iter().find(|tool| tool.agent == child).unwrap();
            assert!(matches!(
                &failure.error,
                Some(Error::PermissionRejected(PermissionDenied {
                    kind: DenialKind::FieldRule,
                    source: DenialSource::Role,
                    ..
                }))
            ));
            assert!(
                state.approval.audit.iter().any(|audit| audit.agent == child
                    && audit.source == "role"
                    && audit.decision == "deny")
            );
            client.shutdown().await.unwrap();
        })
        .await;
}
