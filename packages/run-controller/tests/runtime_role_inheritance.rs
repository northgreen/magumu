//! 运行期继承传播与真实授权前撤权；每个异步场景均有独立截止时间。
use magumu_run_controller::*;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{cell::Cell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

fn configuration(seed: &str) -> AgentSettings {
    AgentSettings::parse(
        &json!({
            "providers": [],
            "roles": [
                {"name": "parent", "system_prompt": seed, "tools": ["test.effect"],
                    "write": true, "confirm_write": false, "permissions": [
                        {"id": "same", "tool": "test.effect", "effect": "allow"}
                    ]},
                {"name": "child", "extends": "parent"},
                {"name": "override", "extends": "parent", "write": true,
                    "tools": ["test.effect"], "permissions": [
                        {"id": "same", "tool": "test.effect", "effect": "allow"}
                    ]}
            ]
        })
        .to_string(),
    )
    .unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4))]
    #[test]
    fn parent_updates_propagate_and_prompt_edits_keep_inheritance(seed in "[a-z]{1,16}") {
        run_local(async move { snapshot_scenario(seed).await });
    }

    #[test]
    fn inherited_revocation_precedes_real_tool_callback(seed in "[a-z]{1,16}") {
        run_local(async move {
            for mode in 0..3 { authorization_scenario(&seed, mode).await; }
        });
    }
}

fn run_local(future: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async {
            tokio::time::timeout(Duration::from_secs(40), future)
                .await
                .unwrap();
        }));
}

async fn snapshot_scenario(seed: String) {
    let client = start(
        configuration(&seed),
        BTreeMap::new(),
        Tools::default(),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap()
    .client;
    let child = client.snapshot().await.unwrap().roles["child"].clone();
    client
        .command(Command::UpdateRolePrompt {
            role: "child".into(),
            expected: child,
            prompt: format!("child-{seed}"),
        })
        .await
        .unwrap();
    let mut parent = client.snapshot().await.unwrap().roles["parent"].clone();
    parent.tools.clear();
    parent.write = false;
    parent.permissions[0].effect = permission::Effect::Deny;
    client.command(Command::UpdateRole(parent)).await.unwrap();
    let snapshot = client.snapshot().await.unwrap();
    let child = &snapshot.roles["child"];
    assert!(child.tools.is_empty());
    assert!(!child.write);
    assert_eq!(child.permissions[0].effect, permission::Effect::Deny);
    assert_eq!(child.system_prompt, format!("child-{seed}"));
    let explicit = &snapshot.roles["override"];
    assert!(explicit.tools.contains(&"test.effect".into()));
    assert!(explicit.write);
    assert_eq!(explicit.permissions[0].effect, permission::Effect::Allow);
    let mut invalid = snapshot.roles["parent"].clone();
    invalid.capabilities.push(format!("missing-{seed}"));
    assert!(client.command(Command::UpdateRole(invalid)).await.is_err());
    let unchanged = client.snapshot().await.unwrap();
    assert_eq!(unchanged.roles, snapshot.roles);
    assert_eq!(unchanged.approval.revision, snapshot.approval.revision);
    // 重复父更新仍沿同一图传播；子提示词保持独立覆盖。
    let mut parent = snapshot.roles["parent"].clone();
    parent.tools.push("fs.read".into());
    parent.write = true;
    client.command(Command::UpdateRole(parent)).await.unwrap();
    let snapshot = client.snapshot().await.unwrap();
    assert!(snapshot.roles["child"].tools.contains(&"fs.read".into()));
    assert!(snapshot.roles["child"].write);
    assert_eq!(
        snapshot.roles["child"].system_prompt,
        format!("child-{seed}")
    );
    client.shutdown().await.unwrap();
}

struct PausedModel {
    first: Cell<bool>,
    entered: Rc<Notify>,
    release: Rc<Notify>,
}
impl Model for PausedModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let first = self.first.replace(false);
        let entered = self.entered.clone();
        let release = self.release.clone();
        Box::pin(async move {
            if first {
                assert!(
                    request.tools.iter().any(|tool| tool.name == "test.effect")
                );
                entered.notify_one();
                tokio::select! {
                    _ = release.notified() => {},
                    _ = cancel.cancelled() => return Err(Error::Cancelled),
                }
                events
                    .send(ModelEvent::Call(ToolCall {
                        id: "effect".into(),
                        name: "test.effect".into(),
                        arguments: json!({}),
                    }))
                    .await
                    .map_err(|_| Error::Cancelled)?;
            } else {
                events
                    .send(ModelEvent::Text("done".into()))
                    .await
                    .map_err(|_| Error::Cancelled)?;
            }
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Cancelled)
        })
    }
}

struct Effect(Rc<Cell<usize>>);
impl Tool for Effect {
    fn execute(
        &self,
        context: ToolContext,
        _: Value,
    ) -> LocalFuture<Result<Value>> {
        self.0.set(self.0.get() + 1);
        Box::pin(async move {
            std::fs::write(context.workspace.join("effect"), "called")?;
            Ok(json!({"called": true}))
        })
    }
}

async fn authorization_scenario(seed: &str, mode: u8) {
    let root = tempfile::tempdir().unwrap();
    let calls = Rc::new(Cell::new(0));
    let tools = Tools::default();
    let _registration = tools
        .register(
            ToolSpec {
                name: "test.effect".into(),
                description: "计数并写入隔离证据文件".into(),
                input: json!({"type": "object"}),
                output: json!({"type": "object"}),
                generation: 0,
                permission: Permission::Write,
                parallel: false,
                default_policy: None,
            },
            Effect(calls.clone()),
        )
        .unwrap();
    let entered = Rc::new(Notify::new());
    let release = Rc::new(Notify::new());
    let model: Rc<dyn Model> = Rc::new(PausedModel {
        first: Cell::new(true),
        entered: entered.clone(),
        release: release.clone(),
    });
    let client = start(
        configuration(seed),
        BTreeMap::from([("test".into(), model)]),
        tools,
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap()
    .client;
    let agent = client
        .command(Command::CreateAgent {
            name: seed.into(),
            role: "child".into(),
            model: "test".into(),
            workspace: root.path().into(),
        })
        .await
        .unwrap();
    let turn = client
        .command(Command::SendMessage {
            agent,
            text: seed.into(),
            blocks: vec![],
        })
        .await
        .unwrap();
    entered.notified().await;
    let mut parent = client.snapshot().await.unwrap().roles["parent"].clone();
    match mode {
        0 => parent.tools.clear(),
        1 => parent.write = false,
        _ => parent.permissions[0].effect = permission::Effect::Deny,
    }
    client.command(Command::UpdateRole(parent)).await.unwrap();
    release.notify_one();
    let snapshot = wait(&client, turn).await;
    assert_eq!(calls.get(), 0);
    assert!(!root.path().join("effect").exists());
    assert!(
        snapshot.tools.iter().any(|tool| {
            tool.name == "test.effect"
                && matches!(
                    &tool.error,
                    Some(
                        Error::PermissionDenied(_)
                            | Error::PermissionRejected(_)
                    )
                )
        }),
        "必须记录真实调用的显式授权拒绝：{:?}",
        snapshot.tools
    );
    client.shutdown().await.unwrap();
}

async fn wait(client: &Client, turn: Id) -> Snapshot {
    let mut events = client.subscribe();
    loop {
        let snapshot = client.snapshot().await.unwrap();
        if snapshot.turns[&turn].execution.state.terminal() {
            return snapshot;
        }
        events.recv().await.unwrap();
    }
}
