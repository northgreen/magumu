//! UI的agent桥接组件；订阅泵归组件所有，关闭UI不会调用全局agent.shutdown
use super::desktop::DesktopSession;
use composition_compat::{
    Contract, Effect, ExportObject, GuestContext, LocalExecutor, Object, Value as Wire,
    component_interface,
};
use next_agent::components::coordinator::{CoordinatorServiceClient, EventStreamClient};
use next_agent::{Application, Client, Command, Error, Event, Result, Snapshot};
use std::{cell::RefCell, rc::Rc};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
const INTERFACE: &str = "ui.agent_bridge/v1";
fn contract() -> Contract {
    BridgeService::contract()
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("agent界面桥接调用失败：{error}"))
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::Script(error.to_string())
}
struct BridgeService {
    backend: Object,
}
#[component_interface(namespace = "ui", name = "agent_bridge", version = 1)]
impl BridgeService {
    pub async fn command(
        &self,
        context: GuestContext,
        input: String,
    ) -> composition_compat::Result<String> {
        CoordinatorServiceClient::new(self.backend.clone(), context)?
            .command(input)
            .await
    }
    pub async fn snapshot(&self, context: GuestContext) -> composition_compat::Result<String> {
        CoordinatorServiceClient::new(self.backend.clone(), context)?
            .snapshot()
            .await
    }
}
/// 订阅资源先登记清理，再发布桥接入口；事件泵不能脱离UI组件独立存活
struct Subscription {
    scope: composition_host::Scope,
    stream: Object,
    task: tokio::task::JoinHandle<()>,
    stop: CancellationToken,
}
impl Subscription {
    async fn start(
        application: &Application,
        owner: &GuestContext,
        backend: &Object,
        events: broadcast::Sender<Event>,
    ) -> composition_compat::Result<Self> {
        let scope = application
            .scope_in(
                owner,
                "ui.agent.subscription",
                vec![next_agent::components::coordinator::INTERFACE.into()],
            )
            .await?;
        let client = CoordinatorServiceClient::new(backend.clone(), scope.context())?;
        let stream = client.subscribe().await?.object;
        let client = EventStreamClient::new(stream.clone(), scope.context())?;
        let stop = CancellationToken::new();
        let task = tokio::task::spawn_local(pump_events(client, events, stop.clone()));
        Ok(Self {
            scope,
            stream,
            task,
            stop,
        })
    }
    async fn close(self, context: GuestContext) -> composition_compat::Result<()> {
        self.stop.cancel();
        let close = match EventStreamClient::new(self.stream, context) {
            Ok(client) => client.close().await,
            Err(error) => Err(error),
        };
        let join = self.task.await.map_err(foreign);
        let cleanup = self.scope.close().await;
        close?;
        join?;
        cleanup?;
        Ok(())
    }
}
async fn pump_events(
    client: EventStreamClient,
    events: broadcast::Sender<Event>,
    stop: CancellationToken,
) {
    loop {
        let result = client.next().await;
        if stop.is_cancelled() {
            break;
        }
        match result {
            Ok(input) => match serde_json::from_str::<Result<Event>>(&input) {
                Ok(Ok(event)) => {
                    let _ = events.send(event);
                }
                _ => {
                    let _ = events.send(Event {
                        sequence: u64::MAX,
                        kind: next_agent::EventKind::Changed,
                    });
                    tokio::task::yield_now().await;
                }
            },
            Err(_) => {
                let _ = events.send(Event {
                    sequence: u64::MAX,
                    kind: next_agent::EventKind::Closed,
                });
                break;
            }
        }
    }
}
async fn register_subscription(
    owner: &GuestContext,
    executor: &LocalExecutor,
    subscription: Subscription,
) -> composition_compat::Result<()> {
    let state = Rc::new(RefCell::new(Some(subscription)));
    let cleanup = executor.endpoint(move |_, _| {
        let state = state.clone();
        Box::pin(async move {
            Ok(Effect::new(
                Wire::Null,
                Box::new(move |context| Box::pin(close_subscription(state, context))),
            ))
        })
    })?;
    owner.invoke(cleanup, Wire::Null).await?;
    Ok(())
}
async fn close_subscription(
    state: Rc<RefCell<Option<Subscription>>>,
    context: GuestContext,
) -> composition_compat::Result<()> {
    let subscription = state.borrow_mut().take();
    if let Some(subscription) = subscription {
        subscription.close(context).await?;
    }
    Ok(())
}
#[derive(Clone)]
pub struct AgentBridge {
    scope: composition_host::Scope,
    client: BridgeServiceClient,
    events: broadcast::Sender<Event>,
    service: composition_host::Service,
}
impl AgentBridge {
    pub async fn mount(desktop: &DesktopSession, _: &Client) -> Result<Self> {
        let application = desktop.application();
        let (events, _) = broadcast::channel(256);
        let source = events.clone();
        let host = application.clone();
        let service = application
            .provide_in(
                &desktop.root_context(),
                contract(),
                vec![next_agent::components::coordinator::INTERFACE.into()],
                move |owner, executor| {
                    let application = host.clone();
                    let events = source.clone();
                    Box::pin(activate(application, owner, executor, events))
                },
            )
            .await
            .map_err(bridge)?;
        let scope = application
            .scope_in(
                &desktop.root_context(),
                "ui.agent.client",
                vec![INTERFACE.into()],
            )
            .await
            .map_err(bridge)?;
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let client = BridgeServiceClient::new(object, scope.context()).map_err(bridge)?;
        Ok(Self {
            scope,
            client,
            events,
            service,
        })
    }
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }
    pub async fn snapshot(&self) -> Result<Snapshot> {
        let output = self.client.snapshot().await.map_err(bridge)?;
        tokio::task::spawn_blocking(move || serde_json::from_str::<Result<Snapshot>>(&output))
            .await
            .map_err(|error| Error::Protocol(format!("快照解码任务失败：{error}")))?
            .map_err(Error::from)?
    }
    pub async fn command(&self, command: Command) -> Result<next_agent::Id> {
        let output = self
            .client
            .command(serde_json::to_string(&command)?)
            .await
            .map_err(bridge)?;
        serde_json::from_str::<Result<next_agent::Id>>(&output).map_err(Error::from)?
    }
    pub async fn close(self) -> Result<()> {
        self.scope.close().await.map_err(bridge)?;
        self.service.retire().await.map_err(bridge)
    }
}
async fn activate(
    application: Application,
    owner: GuestContext,
    executor: LocalExecutor,
    events: broadcast::Sender<Event>,
) -> composition_compat::Result<Object> {
    let backend = owner
        .require_object(next_agent::components::coordinator::INTERFACE)
        .await?;
    let subscription = Subscription::start(&application, &owner, &backend, events).await?;
    register_subscription(&owner, &executor, subscription).await?;
    Rc::new(BridgeService { backend }).export(&executor, owner)
}
#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn generated_bridge_keeps_previous_wire_contract() {
        let previous = Contract {
            interface: InterfaceId {
                namespace: "ui".into(),
                name: "agent_bridge".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([
                (
                    "command".into(),
                    Method {
                        arguments: vec![Shape::String],
                        output: Shape::String,
                    },
                ),
                (
                    "snapshot".into(),
                    Method {
                        arguments: vec![],
                        output: Shape::String,
                    },
                ),
            ]),
        };
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
