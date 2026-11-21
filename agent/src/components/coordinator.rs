//! 业务状态仍由单写者处理；此服务只提供受管的命令、快照和事件能力
use crate::*;
use composition_compat::{
    Contract, Effect, ExportObject, GuestContext, LocalExecutor, Object, ObjectRef, TypedEffect,
    Value as Wire, component_interface,
};
use std::{cell::RefCell, rc::Rc};
use tokio::sync::{Mutex, broadcast, watch};
use tokio_util::sync::CancellationToken;

pub const INTERFACE: &str = "agent.coordinator/v1";
type Completion = watch::Receiver<Option<Result<()>>>;

pub fn contract() -> Contract {
    CoordinatorService::contract()
}
pub struct CoordinatorService {
    client: Client,
    executor: LocalExecutor,
}
#[component_interface(namespace = "agent", name = "coordinator", version = 1)]
impl CoordinatorService {
    pub async fn command(&self, input: String) -> composition_compat::Result<String> {
        let command = serde_json::from_str(&input).map_err(foreign)?;
        json_result(self.client.raw_command(command).await)
    }
    pub async fn snapshot(&self) -> composition_compat::Result<String> {
        let snapshot = snapshot_with_catalog(&self.client).await;
        tokio::task::spawn_blocking(move || serde_json::to_string(&snapshot))
            .await
            .map_err(foreign)?
            .map_err(foreign)
    }
    pub fn subscribe(
        &self,
        caller: GuestContext,
    ) -> composition_compat::Result<TypedEffect<ObjectRef<EventStream>>> {
        export_events(&self.executor, caller, self.client.subscribe())
    }
}
pub struct EventStream {
    events: Mutex<broadcast::Receiver<Event>>,
    cancel: CancellationToken,
}
#[component_interface(namespace = "agent", name = "events", version = 1)]
impl EventStream {
    pub fn close(&self) -> composition_compat::Result<()> {
        self.cancel.cancel();
        Ok(())
    }
    pub async fn next(&self) -> composition_compat::Result<String> {
        json_result(next_event(&self.events, &self.cancel).await)
    }
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("调度组件调用失败：{error}"))
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::Script(error.to_string())
}

pub(crate) async fn install(
    application: &Application,
    client: Client,
    done: Completion,
) -> Result<GuestContext> {
    let owner_slot = Rc::new(RefCell::new(None));
    application
        .install::<CoordinatorAssembly>(CoordinatorAssemblyInputs {
            client,
            done,
            owner_slot: owner_slot.clone(),
        })
        .await
        .map_err(bridge)?;

    owner_slot.borrow_mut().take().ok_or(Error::Interrupted)
}
#[derive(composition_host::Component)]
#[component(contracts=vec![contract()],initialize=initialize_coordinator,exports=export_assembly)]
struct CoordinatorAssembly {
    #[inject]
    _journal: super::journal::JournalServiceClient,
    #[inject]
    _workspace: super::workspace::WorkspaceServiceClient,
    #[input]
    client: Client,
    #[input]
    done: Completion,
    #[input]
    owner_slot: Rc<RefCell<Option<GuestContext>>>,
}
async fn initialize_coordinator(
    instance: CoordinatorAssembly,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<CoordinatorAssembly> {
    *instance.owner_slot.borrow_mut() = Some(owner.clone());
    register_shutdown(
        &owner,
        &executor,
        instance.client.clone(),
        instance.done.clone(),
    )
    .await?;
    Ok(instance)
}
fn export_assembly(
    instance: Rc<CoordinatorAssembly>,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Vec<Object>> {
    Ok(vec![export_coordinator(
        &executor,
        owner,
        instance.client.clone(),
    )?])
}

/// 关闭Actor的责任先登记到组件上；清理时沿已提交的Journal依赖完成最终落盘
async fn register_shutdown(
    owner: &GuestContext,
    executor: &LocalExecutor,
    client: Client,
    done: Completion,
) -> composition_compat::Result<()> {
    let cleanup = executor.endpoint(move |_, _| {
        let client = client.clone();
        let done = done.clone();
        Box::pin(async move {
            Ok(Effect::new(
                Wire::Null,
                Box::new(move |context| Box::pin(shutdown_actor(client, done, context))),
            ))
        })
    })?;
    owner.invoke(cleanup, Wire::Null).await?;
    Ok(())
}

async fn shutdown_actor(
    client: Client,
    mut done: Completion,
    context: GuestContext,
) -> composition_compat::Result<()> {
    if done.borrow().is_none() {
        // 关闭请求可能与Actor的终态通知同时完成，已有终态时以Actor结果为准
        if let Err(error) = client.raw_shutdown_in(Some(context)).await
            && done.borrow().is_none()
        {
            return Err(foreign(error));
        }
        while done.borrow().is_none() {
            done.changed().await.map_err(foreign)?;
        }
    }
    done.borrow()
        .clone()
        .ok_or(composition_compat::Error::Closed)?
        .map_err(foreign)
}

fn export_coordinator(
    executor: &LocalExecutor,
    owner: GuestContext,
    client: Client,
) -> composition_compat::Result<Object> {
    Rc::new(CoordinatorService {
        client,
        executor: executor.clone(),
    })
    .export(executor, owner)
}

async fn snapshot_with_catalog(client: &Client) -> Result<Snapshot> {
    let mut snapshot = client.raw_snapshot().await?;
    snapshot.catalog = super::catalog::snapshot(&client.application()).await?;
    Ok(snapshot)
}

/// 业务失败仍在JSON的Result内传递，不能降成跨语言桥接错误
fn json_result<T: serde::Serialize>(result: Result<T>) -> composition_compat::Result<String> {
    serde_json::to_string(&result).map_err(foreign)
}

/// 每次订阅有独立的接收游标和取消信号，生命周期归调用者作用域
fn export_events(
    executor: &LocalExecutor,
    caller: GuestContext,
    events: broadcast::Receiver<Event>,
) -> composition_compat::Result<TypedEffect<ObjectRef<EventStream>>> {
    let cancel = CancellationToken::new();
    let cleanup = cancel.clone();
    let object = Rc::new(EventStream {
        events: Mutex::new(events),
        cancel,
    })
    .export(executor, caller)?;
    Ok(TypedEffect::new(
        ObjectRef::new(object)?,
        Box::new(move |_| {
            Box::pin(async move {
                cleanup.cancel();
                Ok(())
            })
        }),
    ))
}

async fn next_event(
    events: &Mutex<broadcast::Receiver<Event>>,
    cancel: &CancellationToken,
) -> Result<Event> {
    let mut events = events.lock().await;
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Error::Cancelled),
        event = events.recv() => event.map_err(|error| {
            Error::Protocol(format!("事件流需重新获取快照：{error}"))
        }),
    }
}

async fn call(client: &Client, command: Option<String>) -> Result<String> {
    client.wait_ready().await?;
    let application = client.application();
    let scope = application
        .scope("coordinator.client", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let service = CoordinatorServiceClient::new(object, scope.context()).map_err(bridge)?;
        match command {
            Some(input) => service.command(input).await.map_err(bridge),
            None => service.snapshot().await.map_err(bridge),
        }
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|output| cleanup.map(|_| output))
}
pub(crate) async fn command(client: &Client, command: Command) -> Result<Id> {
    serde_json::from_str::<Result<Id>>(&call(client, Some(serde_json::to_string(&command)?)).await?)
        .map_err(Error::from)?
}
pub(crate) async fn snapshot(client: &Client) -> Result<Snapshot> {
    let output = call(client, None).await?;
    tokio::task::spawn_blocking(move || serde_json::from_str::<Result<Snapshot>>(&output))
        .await
        .map_err(|error| Error::Protocol(format!("快照解码任务失败：{error}")))?
        .map_err(Error::from)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn generated_coordinator_and_event_stream_preserve_previous_contracts() {
        let events_id = InterfaceId {
            namespace: "agent".into(),
            name: "events".into(),
            major: 1,
        };
        let previous = Contract {
            interface: InterfaceId {
                namespace: "agent".into(),
                name: "coordinator".into(),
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
                (
                    "subscribe".into(),
                    Method {
                        arguments: vec![],
                        output: Shape::Object(events_id.clone()),
                    },
                ),
            ]),
        };
        let events = Contract {
            interface: events_id,
            types: BTreeMap::new(),
            methods: BTreeMap::from([
                (
                    "next".into(),
                    Method {
                        arguments: vec![],
                        output: Shape::String,
                    },
                ),
                (
                    "close".into(),
                    Method {
                        arguments: vec![],
                        output: Shape::Null,
                    },
                ),
            ]),
        };
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
        assert_eq!(
            EventStream::contract().fingerprint().unwrap(),
            events.fingerprint().unwrap()
        );
    }

    #[tokio::test]
    async fn event_stream_preserves_order_and_reports_lag_as_resync_error() {
        let (sender, receiver) = broadcast::channel(1);
        let events = Mutex::new(receiver);
        let cancel = CancellationToken::new();
        sender
            .send(Event {
                sequence: 1,
                kind: EventKind::Changed,
            })
            .unwrap();
        assert_eq!(next_event(&events, &cancel).await.unwrap().sequence, 1);
        for sequence in 2..=4 {
            sender
                .send(Event {
                    sequence,
                    kind: EventKind::Changed,
                })
                .unwrap();
        }
        assert!(
            matches!(next_event(&events, &cancel).await, Err(Error::Protocol(message)) if message.starts_with("事件流需重新获取快照："))
        );
    }

    #[tokio::test]
    async fn cancellation_wakes_waiters_and_takes_priority_over_queued_events() {
        let (sender, receiver) = broadcast::channel(1);
        let events = Mutex::new(receiver);
        let cancel = CancellationToken::new();
        let waiting = next_event(&events, &cancel);
        let close = async {
            tokio::task::yield_now().await;
            cancel.cancel();
        };
        let (result, ()) = tokio::join!(waiting, close);
        assert!(matches!(result, Err(Error::Cancelled)));
        sender
            .send(Event {
                sequence: 1,
                kind: EventKind::Changed,
            })
            .unwrap();
        assert!(matches!(
            next_event(&events, &cancel).await,
            Err(Error::Cancelled)
        ));
    }
}
