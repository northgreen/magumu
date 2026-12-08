//! 隔离PTY夹具：内存Journal、临时工作目录、合成模型；不读取真实配置
use composition_host::Application;
use magumu_run_controller::{
    Journal, Model, ModelEvent, ScriptedModel, Tools, start_in_application,
};
use magumu_session_api::*;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
};
const SOURCE: &str = "```mermaid\nflowchart LR\n A[Start] --> B[End]\n```\n";
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    tokio::task::LocalSet::new().run_until(run()).await
}
async fn run() -> Result<()> {
    let app = Application::new();
    let model = ScriptedModel(RefCell::new(VecDeque::from([Ok(vec![
        ModelEvent::Text(SOURCE.into()),
        ModelEvent::Finished,
    ])])));
    let magumu_run_controller::StartedSession {
        client,
        runtime: _runtime,
    } = start_in_application(
        app.clone(),
        magumu_run_controller::AgentSettings::demo(),
        BTreeMap::from([("demo".into(), Rc::new(model) as Rc<dyn Model>)]),
        Tools::in_application(app.clone()),
        Journal::memory(),
        Snapshot::default(),
    )?;
    let directory = tempfile::tempdir()?;
    let agent = client
        .command(Command::CreateAgent {
            name: "diagram-fixture".into(),
            role: "reviewer".into(),
            model: "demo".into(),
            workspace: directory.path().into(),
        })
        .await?;
    // 夹具只生成会话正文，使用普通轮次的真实调度入口。
    let turn = client
        .command(Command::SendMessage {
            agent,
            text: "DIAGRAM_FIXTURE".into(),
            blocks: vec![],
        })
        .await?;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let snapshot = client.snapshot().await?;
            if snapshot.runs.values().any(|run| {
                run.subject == ExecutionSubject::ConversationTurn(turn)
                    && run.state == RunState::Completed
            }) && snapshot.agents[&agent].current.is_none()
            {
                break;
            }
            tokio::task::yield_now().await;
        }
        Ok::<_, Error>(())
    })
    .await
    .map_err(|_| Error::Protocol("合成图表任务超时".into()))??;
    magumu_tui::run(client.clone()).await?;
    client.shutdown().await?;
    app.shutdown()
        .await
        .map_err(|error| Error::Protocol(error.to_string()))
}
