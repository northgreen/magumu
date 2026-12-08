//! 真正经过命令目录与受限Control的检视，不用历史请求冒充下一次上下文。
use composition_compat::{
    ExportObject, GuestContext, ObjectRef, TypedEffect, component_interface,
};
use composition_host::Application;
use crossterm::event::{KeyCode, KeyEvent};
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction},
};
use std::{cell::Cell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio::sync::Notify;

struct DelayedTokens {
    first: Cell<bool>,
    entered: Rc<Notify>,
    release: Rc<Notify>,
    generated: Rc<Cell<usize>>,
}
#[component_interface(
    namespace = "test",
    name = "inspection_model",
    version = 2
)]
impl DelayedTokens {
    pub async fn tokens(
        &self,
        _input: TokenInput,
    ) -> composition_compat::Result<u64> {
        if self.first.replace(false) {
            self.entered.notify_one();
            self.release.notified().await;
        }
        Ok(1)
    }
    pub async fn generate(
        &self,
        _context: GuestContext,
        _request: ModelRequest,
        _observer: ObjectRef<
            magumu_run_controller::components::model::ModelObserver,
        >,
    ) -> composition_compat::Result<TypedEffect<Result<()>>> {
        self.generated.set(self.generated.get() + 1);
        Ok(TypedEffect::read(Err(Error::Model(
            "检视不能调用generate".into(),
        ))))
    }
}
struct Fixture {
    app: Application,
    client: Client,
    desktop: DesktopSession,
    entered: Rc<Notify>,
    release: Rc<Notify>,
    generated: Rc<Cell<usize>>,
    _root: tempfile::TempDir,
}
impl Fixture {
    async fn new(delay: bool) -> Self {
        let app = Application::new();
        app.start().await.unwrap();
        let entered = Rc::new(Notify::new());
        let release = Rc::new(Notify::new());
        let generated = Rc::new(Cell::new(0));
        let service = Rc::new(DelayedTokens {
            first: Cell::new(delay),
            entered: entered.clone(),
            release: release.clone(),
            generated: generated.clone(),
        });
        let contract =
            magumu_run_controller::components::model::contract("test");
        let identity = contract.interface.clone();
        app.provide(contract, move |owner, executor| {
            let service = service.clone();
            let identity = identity.clone();
            Box::pin(async move {
                service.export_owned(&executor, owner.core_owner(), identity)
            })
        })
        .await
        .unwrap();
        let mut config = magumu_run_controller::AgentSettings::demo();
        config.context_limit = 300_000;
        let magumu_run_controller::StartedSession {
            client,
            runtime: _runtime,
        } = start_in_application(
            app.clone(),
            config,
            BTreeMap::from([(
                "test".into(),
                Rc::new(DemoModel) as Rc<dyn Model>,
            )]),
            Tools::in_application(app.clone()),
            Journal::memory(),
            Snapshot::default(),
        )
        .unwrap();
        let root = tempfile::tempdir().unwrap();
        client
            .command(Command::CreateAgent {
                name: "inspector".into(),
                role: "reviewer".into(),
                model: "test".into(),
                workspace: root.path().into(),
            })
            .await
            .unwrap();
        let desktop = DesktopSession::mount(&client, Bindings::default())
            .await
            .unwrap();
        Self {
            app,
            client,
            desktop,
            entered,
            release,
            generated,
            _root: root,
        }
    }
    async fn submit(&self, text: String) {
        self.desktop
            .dispatch(InputAction::Paste(text))
            .await
            .unwrap();
        self.desktop
            .dispatch(InputAction::Key(KeyEvent::from(KeyCode::Enter)))
            .await
            .unwrap();
    }
    async fn viewer(&self, marker: &str) -> String {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let state = self.desktop.inspect().await.unwrap();
                if let Some(buffer) = state.buffers.iter().find(|buffer| {
                    buffer.title == "INSPECT CONTEXT"
                        && buffer.text.contains(marker)
                }) {
                    return buffer.text.clone();
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap_or_else(|error| panic!("viewer未出现：{error}"))
    }
    async fn close(self) {
        self.release.notify_waiters();
        self.desktop.close().await.unwrap();
        self.client.shutdown().await.unwrap();
        self.app.shutdown().await.unwrap();
        assert_eq!(self.app.executor().live_endpoints(), 0);
    }
}
#[tokio::test]
async fn command_previews_full_draft_in_bounded_pages_without_creating_tasks() {
    tokio::task::LocalSet::new()
        .run_until(pages_scenario())
        .await;
}
async fn pages_scenario() {
    let fixture = Fixture::new(false).await;
    let before = fixture.client.snapshot().await.unwrap();
    let draft = format!("PREVIEW_BEGIN\n{}\nPREVIEW_END", "x".repeat(100_000));
    fixture.submit(format!("/inspect context -- {draft}")).await;
    let first = fixture.viewer("PREVIEW_BEGIN").await;
    assert!(first.contains("第 1/"));
    assert!(first.contains(" · M0") && first.contains(" · M1"));
    assert!(first.contains("尚未确定"));
    assert!(!first.contains("PREVIEW_END"));
    assert!(
        first.len() < 70_000,
        "界面每次只持有一页，不截掉未展示的上下文"
    );
    fixture
        .desktop
        .dispatch(InputAction::Key(KeyEvent::from(KeyCode::Esc)))
        .await
        .unwrap();
    fixture
        .submit(format!("/inspect context --page 2 -- {draft}"))
        .await;
    let second = fixture.viewer("PREVIEW_END").await;
    assert!(second.contains("第 2/"));
    assert!(second.len() < 70_000);
    assert_eq!(fixture.generated.get(), 0);
    let after = fixture.client.snapshot().await.unwrap();
    assert_eq!(after.sequence, before.sequence);
    assert_eq!(after.next_id, before.next_id);
    assert!(after.tasks.is_empty() && after.runs.is_empty());
    assert_eq!(
        serde_json::to_value(after.sessions).unwrap(),
        serde_json::to_value(before.sessions).unwrap()
    );
    fixture.close().await;
}
#[tokio::test]
async fn late_inspection_cannot_open_a_viewer_in_a_different_target_window() {
    tokio::task::LocalSet::new()
        .run_until(late_scenario())
        .await;
}
async fn late_scenario() {
    let fixture = Fixture::new(true).await;
    fixture
        .submit("/inspect context -- private draft".into())
        .await;
    tokio::time::timeout(Duration::from_secs(3), fixture.entered.notified())
        .await
        .unwrap();
    let origin = fixture.desktop.inspect().await.unwrap().focused;
    fixture
        .desktop
        .dispatch(InputAction::Invoke {
            action: "ui.window.next".into(),
            args: serde_json::json!({}),
        })
        .await
        .unwrap();
    assert_ne!(fixture.desktop.inspect().await.unwrap().focused, origin);
    fixture.release.notify_one();
    let state = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let state = fixture.desktop.inspect().await.unwrap();
            if state.message.contains("目标") {
                return state;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(
        !state
            .buffers
            .iter()
            .any(|buffer| buffer.title == "INSPECT CONTEXT")
    );
    assert_eq!(fixture.generated.get(), 0);
    assert!(fixture.client.snapshot().await.unwrap().tasks.is_empty());
    fixture.close().await;
}

#[tokio::test]
async fn changed_role_config_preserves_frozen_prompt_in_the_preview() {
    tokio::task::LocalSet::new()
        .run_until(role_change_scenario())
        .await;
}
async fn role_change_scenario() {
    let fixture = Fixture::new(true).await;
    let mut role =
        fixture.client.snapshot().await.unwrap().roles["reviewer"].clone();
    let previous = role.system_prompt.clone();
    fixture.submit("/inspect context".into()).await;
    tokio::time::timeout(Duration::from_secs(3), fixture.entered.notified())
        .await
        .unwrap();
    role.system_prompt = "UPDATED_INSPECTION_RULE".into();
    fixture
        .client
        .command(Command::UpdateRole(role))
        .await
        .unwrap();
    let sequence = fixture.client.snapshot().await.unwrap().sequence;
    fixture.release.notify_one();
    // 更新角色配置保留已有指令快照，预览沿用同一已发布正文。
    let text = fixture.viewer(&previous).await;
    assert!(!text.contains("UPDATED_INSPECTION_RULE"));
    let after = fixture.client.snapshot().await.unwrap();
    assert_eq!(
        after.roles["reviewer"].system_prompt,
        "UPDATED_INSPECTION_RULE"
    );
    assert_eq!(after.sequence, sequence);
    assert!(after.runs.is_empty());
    assert!(
        after
            .sessions
            .values()
            .all(|session| session.recovery.materialized.is_none())
    );
    assert_eq!(fixture.generated.get(), 0);
    fixture.close().await;
}

#[tokio::test]
async fn closing_the_desktop_drains_an_already_accepted_token_counter() {
    tokio::task::LocalSet::new()
        .run_until(close_scenario())
        .await;
}
async fn close_scenario() {
    let fixture = Fixture::new(true).await;
    fixture.submit("/inspect context".into()).await;
    tokio::time::timeout(Duration::from_secs(3), fixture.entered.notified())
        .await
        .unwrap();
    // 跨组件调用一旦接受就必须排空，不能强丢未知实现可能登记的回执。
    // 先开始关闭，再放行受控计数器，验证没有循环等待或残余端点。
    let closed = tokio::task::spawn_local(fixture.desktop.clone().close());
    tokio::task::yield_now().await;
    assert!(!closed.is_finished());
    fixture.release.notify_one();
    tokio::time::timeout(Duration::from_secs(3), closed)
        .await
        .expect("已接受的检视调用返回后，UI必须能正常排空")
        .unwrap()
        .unwrap();
    assert_eq!(fixture.generated.get(), 0);
    fixture.close().await;
}
