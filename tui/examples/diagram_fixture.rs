//! 隔离PTY夹具：内存Journal、临时工作目录、合成模型；不读取真实配置
use magumu_agent::*;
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
    let client = start_in_application(
        app.clone(),
        Config::demo(),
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
    let task = client
        .command(Command::CreateTask {
            title: "DIAGRAM_FIXTURE".into(),
            acceptance: "synthetic".into(),
            parent: None,
            dependencies: vec![],
        })
        .await?;
    let revision = client.snapshot().await?.tasks[&task].revision;
    client
        .command(Command::Assign {
            task,
            agent,
            revision,
        })
        .await?;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let snapshot = client.snapshot().await?;
            if !snapshot.runs.is_empty()
                && snapshot.agents[&agent].current.is_none()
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
