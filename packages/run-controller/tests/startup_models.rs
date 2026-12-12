//! 启动恢复模型、调度许可与恢复邮件的真实调用。
use magumu_run_controller::*;
use std::{cell::Cell, future::Future, path::Path, rc::Rc, time::Duration};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

const ORIGINAL: &str = "original/model";
const CHOSEN: &str = "chosen/model";
const EARLY: &str = "early/model";

#[derive(Default)]
struct Probe {
    calls: Rc<Cell<usize>>,
    drained: Rc<Cell<usize>>,
    entered: Rc<Notify>,
}

struct CallDrain(Rc<Cell<usize>>);

impl Drop for CallDrain {
    fn drop(&mut self) {
        self.0.set(self.0.get() + 1);
    }
}

impl Model for Probe {
    fn generate(
        &self,
        _request: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        self.calls.set(self.calls.get() + 1);
        let entered = self.entered.clone();
        let drain = CallDrain(self.drained.clone());
        Box::pin(async move {
            let _drain = drain;
            events
                .send(ModelEvent::Text("startup-model-entered".into()))
                .await
                .map_err(|_| Error::Cancelled)?;
            entered.notify_one();
            cancel.cancelled().await;
            Err(Error::Cancelled)
        })
    }
}

async fn run_local(future: impl Future<Output = ()>) {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(10), future)
                .await
                .expect("启动恢复回归须完成真实调用或关闭回执");
        })
        .await;
}

fn models(entries: &[(&str, Rc<Probe>)]) -> Models {
    entries
        .iter()
        .map(|(alias, probe)| ((*alias).into(), probe.clone() as Rc<dyn Model>))
        .collect()
}

fn start_held(
    application: &Application,
    models: Models,
    journal: Journal,
    snapshot: Snapshot,
) -> (Client, StartupHold) {
    let (session, hold) = start_for_initialization(
        application.clone(),
        AgentSettings::demo(),
        models,
        Tools::default(),
        journal,
        snapshot,
        None,
    )
    .unwrap();
    (session.client, hold)
}

async fn add(client: &Client, name: &str, model: &str, root: &Path) -> Id {
    client
        .command(Command::CreateAgent {
            name: name.into(),
            role: "reviewer".into(),
            model: model.into(),
            workspace: root.into(),
        })
        .await
        .unwrap()
}

async fn send_message(client: &Client, agent: Id) -> Id {
    client
        .command(Command::SendMessage {
            agent,
            text: "启动准备完成后执行".into(),
            blocks: vec![],
        })
        .await
        .unwrap()
}

async fn close(application: &Application, client: &Client) {
    client.shutdown().await.unwrap();
    application.shutdown().await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn active_run_replays_same_resolved_model_and_rejects_real_change() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let original = Rc::new(Probe::default());
        let other = Rc::new(Probe::default());
        let mut config = AgentSettings::demo();
        config.default_model = Some(ORIGINAL.into());
        let client = start(
            config,
            models(&[(ORIGINAL, original.clone()), (CHOSEN, other.clone())]),
            Tools::default(),
            Journal::memory(),
            Snapshot::default(),
        )
        .unwrap()
        .client;
        let agent = add(&client, "active", ORIGINAL, root.path()).await;
        let task = send_message(&client, agent).await;
        original.entered.notified().await;
        let before = client.durable_snapshot().await.unwrap();
        let revision = before.agents[&agent].revision;
        let run = before.turns[&task].execution.attempts[0];

        // 显式重放及缺失别名回退都解析为当前正在调用的同一模型。
        for requested in [ORIGINAL, ORIGINAL, "missing/model"] {
            assert_eq!(
                client
                    .command(Command::ChangeModel {
                        agent,
                        model: requested.into(),
                    })
                    .await
                    .unwrap(),
                agent
            );
            let snapshot = client.durable_snapshot().await.unwrap();
            let owner = &snapshot.agents[&agent];
            assert_eq!(owner.revision, revision);
            assert_eq!(owner.current, Some(task));
            assert_eq!(owner.model, ORIGINAL);
            assert_eq!(snapshot.runs.len(), 1);
            assert_eq!(snapshot.runs[&run].requests.len(), 1);
            assert_eq!(snapshot.runs[&run].requests[0].model, ORIGINAL);
            let choice = &snapshot.model_selections[&agent];
            assert_eq!(choice.requested.as_deref(), Some(requested));
            assert_eq!(choice.resolved, ORIGINAL);
            assert_eq!(original.calls.get(), 1);
            assert_eq!(other.calls.get(), 0);
        }
        assert!(matches!(
            client
                .command(Command::ChangeModel {
                    agent,
                    model: CHOSEN.into(),
                })
                .await,
            Err(Error::InvalidTransition(_))
        ));
        let rejected = client.durable_snapshot().await.unwrap();
        assert_eq!(rejected.agents[&agent].revision, revision);
        assert_eq!(rejected.agents[&agent].current, Some(task));
        assert_eq!(rejected.agents[&agent].model, ORIGINAL);
        assert_eq!(rejected.model_selections[&agent].resolved, ORIGINAL);
        assert_eq!(
            rejected.model_selections[&agent].requested.as_deref(),
            Some("missing/model")
        );
        client.shutdown().await.unwrap();
        assert_eq!(original.calls.get(), 1);
        assert_eq!(original.drained.get(), 1);
        assert_eq!(other.calls.get(), 0);
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn queued_task_starts_on_model_selected_during_startup() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let application = Application::new();
        let original = Rc::new(Probe::default());
        let chosen = Rc::new(Probe::default());
        let (client, hold) = start_held(
            &application,
            models(&[(ORIGINAL, original.clone()), (CHOSEN, chosen.clone())]),
            Journal::memory(),
            Snapshot::default(),
        );
        let agent = add(&client, "queued", ORIGINAL, root.path()).await;
        let task = client
            .command(Command::CreateTask {
                title: "启动后执行排队任务".into(),
                acceptance: "只调用启动阶段选定的模型".into(),
                parent: None,
                dependencies: vec![],
            })
            .await
            .unwrap();
        client
            .command(Command::Assign {
                task,
                agent,
                revision: 0,
            })
            .await
            .unwrap();
        let queued = client.durable_snapshot().await.unwrap();
        assert!(queued.agents[&agent].queue.contains(&task));
        assert!(queued.runs.is_empty());
        assert_eq!(original.calls.get(), 0);
        assert_eq!(chosen.calls.get(), 0);

        let before =
            serde_json::to_value(client.snapshot().await.unwrap()).unwrap();
        for command in [
            Command::StartBtw {
                agent,
                text: "启动准备期间的旁支请求".into(),
            },
            Command::Compress { agent },
        ] {
            let error = client.command(command).await.unwrap_err();
            assert!(matches!(
                error,
                Error::InvalidTransition(ref message)
                    if message == "启动准备完成后才能开始模型执行"
            ));
            let after =
                serde_json::to_value(client.snapshot().await.unwrap()).unwrap();
            assert_eq!(after, before);
            assert_eq!(original.calls.get(), 0);
            assert_eq!(chosen.calls.get(), 0);
        }

        client
            .command(Command::ChangeModel {
                agent,
                model: CHOSEN.into(),
            })
            .await
            .unwrap();
        let prepared = client.durable_snapshot().await.unwrap();
        assert!(prepared.sequence > queued.sequence);
        assert_eq!(prepared.model_selections[&agent].resolved, CHOSEN);
        assert_eq!(
            prepared.agents[&agent].revision,
            queued.agents[&agent].revision + 1
        );
        assert!(prepared.runs.is_empty());
        assert_eq!(original.calls.get(), 0);
        assert_eq!(chosen.calls.get(), 0);

        hold.release().await.unwrap();
        chosen.entered.notified().await;
        let running = client.durable_snapshot().await.unwrap();
        assert_eq!(running.runs.len(), 1);
        let run = running.runs.values().next().unwrap();
        assert_eq!(run.task, task);
        assert_eq!(run.requests[0].model, CHOSEN);
        assert_eq!(running.agents[&agent].current, Some(task));
        assert_eq!(original.calls.get(), 0);
        assert_eq!(chosen.calls.get(), 1);
        close(&application, &client).await;
        assert_eq!(chosen.drained.get(), 1);
    })
    .await;
}

// 真实事故的六 Agent 形状，末位 Agent 有一封尚未准入请求的邮件。
async fn pending_mail(root: &Path) -> (Snapshot, Id, Id) {
    let application = Application::new();
    let probe = Rc::new(Probe::default());
    let (client, hold) = start_held(
        &application,
        models(&[(ORIGINAL, probe.clone())]),
        Journal::memory(),
        Snapshot::default(),
    );
    let mut agents = Vec::new();
    for index in 0..6 {
        let name = format!("recovered-{index}");
        agents.push(add(&client, &name, ORIGINAL, root).await);
    }
    let recipient = agents[5];
    let mail = client
        .command(Command::Send {
            from: agents[0],
            to: recipient,
            task: None,
            reply_to: None,
            text: "恢复后使用已准备的模型".into(),
        })
        .await
        .unwrap();
    let snapshot = client.durable_snapshot().await.unwrap();
    drop(hold);
    close(&application, &client).await;
    assert_eq!(probe.calls.get(), 0);
    (snapshot, recipient, mail)
}

#[tokio::test(flavor = "current_thread")]
async fn restored_mail_waits_for_late_fallback_and_all_model_recovery() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let (snapshot, recipient, mail) = pending_mail(root.path()).await;
        let path = root.path().join("startup.jsonl");
        let (mut journal, _) = Journal::open(&path).unwrap();
        journal.append(&snapshot).unwrap();
        drop(journal);
        let (journal, recovered) = Journal::open(&path).unwrap();
        assert_eq!(recovered.agents.len(), 6);
        let delivery = recovered.mail.iter().find(|m| m.id == mail).unwrap();
        assert_eq!(delivery.delivery, MailDelivery::Pending);
        let application = Application::new();
        let early = Rc::new(Probe::default());
        let chosen = Rc::new(Probe::default());
        let (client, hold) = start_held(
            &application,
            models(&[(EARLY, early.clone())]),
            journal,
            recovered.clone(),
        );
        client.durable_snapshot().await.unwrap();
        assert_eq!(early.calls.get(), 0);
        components::model::install(
            &application,
            models(&[(CHOSEN, chosen.clone())]),
        )
        .await
        .unwrap();
        client
            .command(Command::SetDefaultModel(CHOSEN.into()))
            .await
            .unwrap();
        for agent in recovered.agents.values() {
            client
                .command(Command::ChangeModel {
                    agent: agent.id,
                    model: agent.model.clone(),
                })
                .await
                .unwrap();
            assert_eq!(early.calls.get(), 0);
            assert_eq!(chosen.calls.get(), 0);
        }
        let prepared = client.durable_snapshot().await.unwrap();
        assert!(prepared.runs.is_empty());
        for agent in recovered.agents.values() {
            assert_eq!(prepared.agents[&agent.id].model, CHOSEN);
            assert_eq!(prepared.agents[&agent.id].revision, agent.revision + 1);
            let choice = &prepared.model_selections[&agent.id];
            assert_eq!(choice.requested.as_deref(), Some(ORIGINAL));
            assert_eq!(choice.resolved, CHOSEN);
            assert_eq!(choice.reason, "default");
        }
        hold.release().await.unwrap();
        chosen.entered.notified().await;
        let running = client.durable_snapshot().await.unwrap();
        assert_eq!(running.runs.len(), 1);
        let run = running.runs.values().next().unwrap();
        assert_eq!(run.agent, recipient);
        assert_eq!(run.requests[0].model, CHOSEN);
        assert!(run.requests[0].runtime_context.contains("恢复后使用"));
        assert_eq!(early.calls.get(), 0);
        assert_eq!(chosen.calls.get(), 1);
        close(&application, &client).await;
        assert_eq!(chosen.drained.get(), 1);
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn failed_startup_drops_hold_and_closes_without_calling_model() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let application = Application::new();
        let probe = Rc::new(Probe::default());
        let (client, hold) = start_held(
            &application,
            models(&[(ORIGINAL, probe.clone())]),
            Journal::memory(),
            Snapshot::default(),
        );
        let agent = add(&client, "failed-startup", ORIGINAL, root.path()).await;
        send_message(&client, agent).await;
        assert!(matches!(
            client
                .command(Command::ChangeModel {
                    agent: Id::MAX,
                    model: ORIGINAL.into(),
                })
                .await,
            Err(Error::Unknown(_))
        ));
        drop(hold);
        application.shutdown().await.unwrap();
        assert_eq!(probe.calls.get(), 0);
        assert_eq!(probe.drained.get(), 0);
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn no_model_startup_releases_and_accepts_later_model_installation() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let application = Application::new();
        let (client, hold) = start_held(
            &application,
            Models::new(),
            Journal::memory(),
            Snapshot::default(),
        );
        let agent = add(&client, "bootstrap", "", root.path()).await;
        assert!(matches!(
            client
                .command(Command::ChangeModel {
                    agent,
                    model: ORIGINAL.into(),
                })
                .await,
            Err(Error::NoAvailableModel)
        ));
        hold.release().await.unwrap();
        assert!(client.durable_snapshot().await.unwrap().runs.is_empty());
        let probe = Rc::new(Probe::default());
        components::model::install(
            &application,
            models(&[(CHOSEN, probe.clone())]),
        )
        .await
        .unwrap();
        client
            .command(Command::ChangeModel {
                agent,
                model: CHOSEN.into(),
            })
            .await
            .unwrap();
        let task = send_message(&client, agent).await;
        probe.entered.notified().await;
        let snapshot = client.durable_snapshot().await.unwrap();
        let run = snapshot.turns[&task].execution.attempts[0];
        assert_eq!(snapshot.runs[&run].requests[0].model, CHOSEN);
        assert_eq!(snapshot.model_selections[&agent].resolved, CHOSEN);
        assert_eq!(probe.calls.get(), 1);
        close(&application, &client).await;
        assert_eq!(probe.drained.get(), 1);
    })
    .await;
}
