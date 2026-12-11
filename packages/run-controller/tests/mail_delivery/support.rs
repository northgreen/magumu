use magumu_run_controller::*;
use std::{cell::RefCell, collections::BTreeMap, path::Path, rc::Rc};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

pub type Respond = dyn Fn(&ModelRequest, usize) -> Vec<ModelEvent>;

pub struct ProbeModel {
    pub requests: RefCell<Vec<ModelRequest>>,
    pub entered: Rc<Notify>,
    pub release: Rc<Notify>,
    pub cancelled: Rc<std::cell::Cell<bool>>,
    hold_first: bool,
    respond: Rc<Respond>,
}
impl ProbeModel {
    pub fn new(
        hold_first: bool,
        respond: impl Fn(&ModelRequest, usize) -> Vec<ModelEvent> + 'static,
    ) -> Rc<Self> {
        Rc::new(Self {
            requests: RefCell::new(vec![]),
            entered: Rc::new(Notify::new()),
            release: Rc::new(Notify::new()),
            cancelled: Rc::new(std::cell::Cell::new(false)),
            hold_first,
            respond: Rc::new(respond),
        })
    }
    pub fn plain(hold_first: bool) -> Rc<Self> {
        Self::new(hold_first, |_, _| vec![ModelEvent::Text("完成".into())])
    }
    pub async fn wait_entered(&self) {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            self.entered.notified(),
        )
        .await
        .expect("本地模型须在十秒内开始调用");
    }
}
impl Model for ProbeModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let index = self.requests.borrow().len();
        let output = (self.respond)(&request, index);
        self.requests.borrow_mut().push(request);
        let entered = self.entered.clone();
        let release = self.release.clone();
        let cancelled = self.cancelled.clone();
        let hold = self.hold_first && index == 0;
        Box::pin(async move {
            entered.notify_one();
            if hold {
                tokio::select! {
                    _ = release.notified() => {},
                    _ = cancel.cancelled() => {
                        cancelled.set(true);
                        return Err(Error::Cancelled);
                    },
                }
            }
            for event in output.into_iter().chain([ModelEvent::Finished]) {
                events.send(event).await.map_err(|_| Error::Cancelled)?;
            }
            Ok(())
        })
    }
}

pub fn config() -> AgentSettings {
    let mut config = AgentSettings::parse(
        &serde_json::json!({
            "providers": [], "roles": [
                {"name": "sender", "system_prompt": "sender", "manage": true,
                    "confirm_write": false,
                    "tools": ["agent.send", "agent.delegate", "test.effect"]},
                {"name": "receiver", "system_prompt": "receiver",
                    "tools": ["agent.send", "test.effect"]}
            ]
        })
        .to_string(),
    )
    .unwrap();
    config.context_limit = 1_000_000;
    config.resources.filesystem_floor_bytes =
        std::num::NonZeroU64::new(1 << 20).unwrap();
    config
}

pub fn start_client(
    config: AgentSettings,
    models: BTreeMap<String, Rc<dyn Model>>,
    journal: Journal,
    snapshot: Snapshot,
) -> Client {
    start(config, models, Tools::default(), journal, snapshot)
        .unwrap()
        .client
}

pub async fn add(client: &Client, role: &str, model: &str, root: &Path) -> Id {
    client
        .command(Command::CreateAgent {
            name: role.into(),
            role: role.into(),
            model: model.into(),
            workspace: root.into(),
        })
        .await
        .unwrap()
}

pub async fn send(client: &Client, from: Id, to: Id, text: &str) -> Id {
    client
        .command(Command::Send {
            from,
            to,
            text: text.into(),
            task: None,
            reply_to: None,
        })
        .await
        .unwrap()
}

pub async fn wait(
    client: &Client,
    ready: impl Fn(&Snapshot) -> bool,
) -> Snapshot {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let mut events = client.subscribe();
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if ready(&snapshot) {
                return snapshot;
            }
            events.recv().await.unwrap();
        }
    })
    .await
    .expect("邮件执行须在十秒内推进")
}

pub fn mail(snapshot: &Snapshot, id: Id) -> &Mail {
    snapshot.mail.iter().find(|mail| mail.id == id).unwrap()
}

pub fn delivered(snapshot: &Snapshot, id: Id) -> Option<(Id, usize)> {
    match snapshot.mail.iter().find(|mail| mail.id == id)?.delivery {
        MailDelivery::Delivered {
            run,
            request_index: Some(index),
        } => Some((run, index)),
        _ => None,
    }
}

pub fn done(snapshot: &Snapshot, agent: Id) -> bool {
    let owner = &snapshot.agents[&agent];
    owner.current.is_none()
        && owner.queue.is_empty()
        && snapshot.runs.values().any(|run| run.agent == agent)
}

/// 邮件夹具保留动作与调用身份，通过当前 send 模型入口发送。
pub fn call(name: &str, mut arguments: serde_json::Value) -> ModelEvent {
    let wire_name = if name == "agent.send" {
        let to = arguments.as_object_mut().unwrap().remove("to").unwrap();
        arguments["target"] = serde_json::json!({"kind": "Agent", "id": to});
        "send"
    } else {
        name
    };
    ModelEvent::Call(ToolCall {
        id: name.replace('.', "-"),
        name: wire_name.into(),
        arguments,
    })
}

pub fn incoming(request: &ModelRequest) -> serde_json::Value {
    request
        .messages
        .iter()
        .rev()
        .filter(|message| message.role == "user")
        .flat_map(|message| message.content.lines())
        .filter_map(|line| serde_json::from_str::<String>(line).ok())
        .flat_map(|execution| {
            execution
                .lines()
                .filter_map(|line| {
                    serde_json::from_str::<serde_json::Value>(line).ok()
                })
                .collect::<Vec<_>>()
        })
        .find(|value| value["kind"] == "agent_mail")
        .expect("模型请求须包含带Agent身份的邮件数据")
}
