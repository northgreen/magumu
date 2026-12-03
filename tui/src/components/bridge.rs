//! UI的agent桥接组件；订阅泵归组件所有，关闭UI不会调用全局agent.shutdown
use super::desktop::DesktopSession;
use composition_compat::{
    Effect, GuestContext, LocalExecutor, Object, Value as Wire,
    component_interface,
};
use magumu_orchestration::components::coordinator::{
    CoordinatorServiceClient, EventStreamClient,
};
use magumu_orchestration::{
    Application, Client, Command, Error, Event, Result, Snapshot,
};
use std::{cell::RefCell, rc::Rc};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
const INTERFACE: &str = "ui.agent_bridge/v2";
#[cfg(test)]
use composition_compat::{Contract, ExportObject};
#[cfg(test)]
fn contract() -> Contract {
    BridgeService::contract()
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("agent界面桥接调用失败：{error}"))
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::Script(error.to_string())
}
#[derive(composition_host::Component)]
#[component(initialize=activate)]
struct BridgeService {
    #[inject]
    backend: CoordinatorServiceClient,
    #[input]
    application: Application,
    #[input]
    events: broadcast::Sender<Event>,
}
#[component_interface(namespace = "ui", name = "agent_bridge", version = 2)]
impl BridgeService {
    pub async fn command(
        &self,
        context: GuestContext,
        input: Command,
    ) -> composition_compat::Result<Result<magumu_orchestration::Id>> {
        self.backend.in_context(context).command(input).await
    }
    pub async fn snapshot(
        &self,
        context: GuestContext,
    ) -> composition_compat::Result<Result<Snapshot>> {
        self.backend.in_context(context).snapshot().await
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
        backend: &CoordinatorServiceClient,
        events: broadcast::Sender<Event>,
    ) -> composition_compat::Result<Self> {
        let scope = application
            .scope_in(
                owner,
                "ui.agent.subscription",
                vec![
                    magumu_orchestration::components::coordinator::INTERFACE
                        .into(),
                ],
            )
            .await?;
        let client = backend.in_context(scope.context());
        let stream = client.subscribe().await?.object;
        let client = EventStreamClient::new(stream.clone(), scope.context())?;
        let stop = CancellationToken::new();
        let task =
            tokio::task::spawn_local(pump_events(client, events, stop.clone()));
        Ok(Self {
            scope,
            stream,
            task,
            stop,
        })
    }
    async fn close(
        self,
        context: GuestContext,
    ) -> composition_compat::Result<()> {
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
            Ok(input) => match input {
                Ok(event) => {
                    let _ = events.send(event);
                }
                _ => {
                    let _ = events.send(Event {
                        sequence: u64::MAX,
                        kind: magumu_orchestration::EventKind::Changed,
                    });
                    tokio::task::yield_now().await;
                }
            },
            Err(_) => {
                let _ = events.send(Event {
                    sequence: u64::MAX,
                    kind: magumu_orchestration::EventKind::Closed,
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
                Box::new(move |context| {
                    Box::pin(close_subscription(state, context))
                }),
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
/// 同Application的受管agent桥接；事件泵与Scope随服务退役一起排空
pub struct AgentBridge {
    scope: composition_host::Scope,
    client: BridgeServiceClient,
    events: broadcast::Sender<Event>,
    service: composition_host::Service,
}
impl AgentBridge {
    /// 在Desktop根下安装桥接，先建立受管订阅再提供快照/命令入口
    pub async fn mount(desktop: &DesktopSession, _: &Client) -> Result<Self> {
        let application = desktop.application();
        let (events, _) = broadcast::channel(256);
        let service = application
            .install_in::<BridgeService>(
                &desktop.root_context(),
                BridgeServiceInputs {
                    application: application.clone(),
                    events: events.clone(),
                },
            )
            .await
            .and_then(composition_host::InstalledComponent::into_service)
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
        let client = BridgeServiceClient::new(object, scope.context())
            .map_err(bridge)?;
        Ok(Self {
            scope,
            client,
            events,
            service,
        })
    }
    /// 订阅有界事件广播；Lagged后调用者须读取权威快照重新同步
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }
    /// 读取协调器权威快照；组件边界错误转Protocol，业务错误保留
    pub async fn snapshot(&self) -> Result<Snapshot> {
        self.client.snapshot().await.map_err(bridge)?
    }
    /// 转交业务命令并等待协调器确认，返回业务身份，不乐观修改UI副本
    pub async fn command(
        &self,
        command: Command,
    ) -> Result<magumu_orchestration::Id> {
        self.client.command(command).await.map_err(bridge)?
    }
    /// 先关闭客户端Scope再退役桥接服务，关闭事件泵，不关闭agent运行时
    pub async fn close(self) -> Result<()> {
        self.scope.close().await.map_err(bridge)?;
        self.service.retire().await.map_err(bridge)
    }
}
async fn activate(
    instance: BridgeService,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<BridgeService> {
    let subscription = Subscription::start(
        &instance.application,
        &owner,
        &instance.backend,
        instance.events.clone(),
    )
    .await?;
    register_subscription(&owner, &executor, subscription).await?;
    Ok(instance)
}
#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn generated_bridge_keeps_previous_wire_contract() {
        let mut previous = Contract {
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
        use composition_compat::ComponentValue;
        previous.interface.major = 2;
        previous.methods.get_mut("command").unwrap().arguments =
            vec![Command::shape(&mut previous.types)];
        previous.methods.get_mut("command").unwrap().output =
            Result::<magumu_orchestration::Id>::shape(&mut previous.types);
        previous.methods.get_mut("snapshot").unwrap().output =
            Result::<Snapshot>::shape(&mut previous.types);
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
