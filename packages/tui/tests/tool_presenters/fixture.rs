//! 各展示场景共享的实际agent/工具/UI装配；测试各自拥有运行时和执行记录
use composition_compat::{Definition, Loader};
use composition_core::{FiberId, View};
use composition_host::Application;
use composition_host::Scope;
use magumu_run_controller::{
    AgentSettings, Journal, Model, ModelEvent, Registration, ScriptedModel,
    Tool, ToolContext, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::{
    Bindings,
    components::{
        DesktopSession, DesktopSnapshot, InputAction, tool_presenters,
    },
};
use serde_json::json;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    time::Duration,
};

pub(super) struct Fixture {
    pub app: Application,
    pub client: Client,
    pub desktop: DesktopSession,
    pub spec: ToolSpec,
    agent: Id,
    loader: Loader,
    _registration: Registration,
    _workspace: tempfile::TempDir,
}
impl Fixture {
    pub async fn new() -> Self {
        Self::with_bootstrap(false).await
    }
    pub async fn with_bootstrap(bootstrap: bool) -> Self {
        let app = Application::new();
        let tools = Tools::in_application(app.clone());
        let registration = tools.register(sample_spec(), Sample).unwrap();
        let spec = tools.snapshot().into_iter().next().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let (journal, restored) =
            Journal::open(&workspace.path().join("presenter.jsonl")).unwrap();
        let models = BTreeMap::from([("demo".into(), scripted_model(&spec))]);
        let magumu_run_controller::StartedSession {
            client,
            runtime: _runtime,
        } = start_in_application(
            app.clone(),
            reviewer_config(&spec),
            models,
            tools,
            journal,
            restored,
        )
        .unwrap();
        let agent = client
            .command(Command::CreateAgent {
                name: "presenter".into(),
                role: "reviewer".into(),
                model: "demo".into(),
                workspace: workspace.path().into(),
            })
            .await
            .unwrap();
        let desktop = if bootstrap {
            let desktop =
                DesktopSession::mount_bootstrap(&app, Bindings::default())
                    .await
                    .unwrap();
            let (attached, prepared) =
                tokio::join!(desktop.attach_agent(&client), async {
                    for _ in 0..24 {
                        desktop
                            .dispatch(InputAction::Prepare {
                                width: 110,
                                height: 26,
                            })
                            .await?;
                        tokio::task::yield_now().await;
                    }
                    magumu_session_api::Result::Ok(())
                },);
            attached.unwrap();
            prepared.unwrap();
            desktop
        } else {
            DesktopSession::mount(&client, Bindings::default())
                .await
                .unwrap()
        };
        let mut loader = Loader::new(app.executor(), app.interfaces());
        loader.backend("lua", composition_lua::LuaJit).unwrap();
        Self {
            app,
            client,
            desktop,
            spec,
            agent,
            loader,
            _registration: registration,
            _workspace: workspace,
        }
    }
    pub fn binding_interface(&self) -> String {
        tool_presenters::bindings::interface(&self.spec)
    }
    pub fn registration_lua(&self) -> String {
        format!(
            "{{tool={:?},generation={}}}",
            self.spec.name, self.spec.generation
        )
    }
    pub async fn mount_lua(&self, name: &str, source: &str) -> FiberId {
        let source = source
            .replace("TOOL_INTERFACE", &self.binding_interface())
            .replace("REGISTRATION_DATA", &self.registration_lua());
        let component = self
            .loader
            .load(Definition {
                name: name.into(),
                backend: "lua".into(),
                source: super::support::lua(source),
                inject: vec![
                    tool_presenters::INTERFACE.into(),
                    self.binding_interface().into(),
                ],
                provide: vec![],
            })
            .unwrap();
        self.app.mount(component, View::default()).await.unwrap()
    }
    pub async fn presenter_scope(&self, name: &str) -> Scope {
        self.app
            .scope_root(
                name,
                vec![
                    tool_presenters::INTERFACE.into(),
                    self.binding_interface(),
                ],
            )
            .await
            .unwrap()
    }
    pub async fn run_task(&self) {
        let turn = self
            .client
            .command(Command::SendMessage {
                agent: self.agent,
                text: "display\nraw preserved".into(),
                blocks: vec![],
            })
            .await
            .unwrap();
        tokio::time::timeout(
            Duration::from_secs(5),
            wait_for_completed_run(&self.client, turn),
        )
        .await
        .expect("工具任务必须完成");
        self.assert_original_result().await;
    }
    pub async fn assert_original_result(&self) {
        let snapshot = self.client.snapshot().await.unwrap();
        assert_eq!(snapshot.tools.len(), 1, "展示操作不能再次执行工具");
        assert_eq!(
            snapshot.tools[0].output,
            Some(json!({"marker":"RAW_ONLY","count":42}))
        );
        assert_eq!(snapshot.tools[0].tool_generation, self.spec.generation);
        assert!(
            snapshot
                .sessions
                .values()
                .flat_map(|session| &session.messages)
                .any(|message| message.role == "tool"
                    && message.content.contains("RAW_ONLY")),
            "模型历史必须保留原始工具输出"
        );
        assert_eq!(snapshot.runs.len(), 1, "展示操作不能重放任务");
    }
    pub async fn refresh(&self) -> String {
        let snapshot = self.client.snapshot().await.unwrap();
        self.desktop
            .dispatch(InputAction::Snapshot(Box::new(snapshot)))
            .await
            .unwrap();
        let changes = self.desktop.subscribe();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let before = *changes.borrow();
                self.desktop
                    .dispatch(InputAction::Prepare {
                        width: 110,
                        height: 35,
                    })
                    .await
                    .unwrap();
                // 每轮有准备预算；继续响应刷新，不把第一轮当成最终画面
                let text = visible_text(self.desktop.inspect().await.unwrap());
                if *changes.borrow() == before
                    && !text.contains("正在读取对话…")
                {
                    return text;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("展示准备必须在有界时间内收敛")
    }
    pub async fn open_details(&self) {
        let snapshot = self.client.snapshot().await.unwrap();
        self.desktop
            .dispatch(InputAction::Invoke {
                action: "ui.tool.details".into(),
                args: json!({"run":snapshot.tools[0].run,"call":"sample-call"}),
            })
            .await
            .unwrap();
    }
    pub async fn close_details(&self) {
        self.desktop
            .dispatch(InputAction::Key(crossterm::event::KeyCode::Esc.into()))
            .await
            .unwrap();
    }
    pub async fn shutdown(self) {
        self.desktop.close().await.unwrap();
        self.client.shutdown().await.unwrap();
        self.app.shutdown().await.unwrap();
        assert_eq!(self.app.executor().live_endpoints(), 0);
    }
}
fn visible_text(snapshot: DesktopSnapshot) -> String {
    let active_tab = snapshot.active.expect("测试界面必须有活动Tab");
    // 已关闭详情的Buffer仍会保留，不能让隐藏的旧结果掩盖摘要回退失败
    let visible = snapshot
        .windows
        .iter()
        .filter(|window| window.tabs.contains(&active_tab))
        .map(|window| window.buffer)
        .collect::<std::collections::BTreeSet<_>>();
    snapshot
        .buffers
        .into_iter()
        .filter(|buffer| visible.contains(&buffer.id))
        .map(|buffer| buffer.text)
        .collect::<Vec<_>>()
        .join("\n")
}
async fn wait_for_completed_run(client: &Client, turn: Id) {
    loop {
        let snapshot = client.snapshot().await.unwrap();
        assert_ne!(snapshot.turns[&turn].execution.state, TaskState::Failed);
        if snapshot
            .runs
            .values()
            .any(|run| run.state == RunState::Completed)
            && snapshot.turns[&turn].execution.state == TaskState::Completed
        {
            return;
        }
        tokio::task::yield_now().await;
    }
}
fn sample_spec() -> ToolSpec {
    ToolSpec {
        default_policy: None,
        name: "sample.read".into(),
        description: "sample".into(),
        input: json!({"type":"object"}),
        output: json!({"type":"object"}),
        generation: 0,
        permission: Permission::Read,
        parallel: true,
    }
}
fn reviewer_config(spec: &ToolSpec) -> AgentSettings {
    let mut config = magumu_run_controller::AgentSettings::demo();
    config
        .roles
        .iter_mut()
        .find(|role| role.name == "reviewer")
        .unwrap()
        .tools
        .push(spec.name.clone());
    config
}
fn scripted_model(spec: &ToolSpec) -> Rc<dyn Model> {
    let call = ToolCall {
        id: "sample-call".into(),
        name: spec.name.clone(),
        arguments: json!({}),
    };
    let requests = VecDeque::from([
        Ok(vec![ModelEvent::Call(call), ModelEvent::Finished]),
        Ok(vec![ModelEvent::Text("done".into()), ModelEvent::Finished]),
    ]);
    Rc::new(ScriptedModel(RefCell::new(requests)))
}
struct Sample;
impl Tool for Sample {
    fn execute(
        &self,
        _: ToolContext,
        _: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        Box::pin(async { Ok(json!({"marker":"RAW_ONLY","count":42})) })
    }
}
