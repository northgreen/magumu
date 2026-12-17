//! 业务状态仍由单写者处理；此服务只提供受管的命令、快照和事件能力
use crate::coordinator::{ActorClient, Input, tui_run};
use crate::*;
use composition_compat::{
    Contract, Effect, ExportObject, GuestContext, LocalExecutor, Object,
    ObjectRef, TypedEffect, Value as Wire,
};
use futures_util::future::LocalBoxFuture;
use magumu_session_api::control::{CoordinatorBackend, EventBackend};
pub use magumu_session_api::control::{
    CoordinatorService, CoordinatorServiceClient, EventStream,
    EventStreamClient, INTERFACE, contract,
};
use magumu_session_api::{RuntimeOverview, components::tui_refresh};
use std::{cell::RefCell, rc::Rc};
use tokio::sync::{Mutex, broadcast, watch};
use tokio_util::sync::CancellationToken;

/// 宿主的一次会话轮次只读查询。
pub mod turn_query;

mod read_session;
mod withdrawn_draft;
mod worker_snapshot;
pub(crate) use read_session::SnapshotReader;

const ENGINE: &str = "agent.coordinator_engine/v6";
type Completion = watch::Receiver<Option<crate::coordinator::ActorCompletion>>;
// Compatibility name used only by the existing private reader submodules.
type Client = ActorClient;
fn engine_contract() -> Contract {
    CoordinatorService::contract_at(composition_compat::InterfaceId {
        namespace: "agent".into(),
        name: "coordinator_engine".into(),
        major: 6,
    })
}
/// 可信宿主的受管门面，业务事实仍由 Actor 单写
struct RuntimeCoordinator {
    client: ActorClient,
    executor: LocalExecutor,
    owner: GuestContext,
}
impl CoordinatorBackend for RuntimeCoordinator {
    /// 为受管只读快照刷新能力目录，保留原协调器调用授权。
    fn prepare_snapshot_read(&self) -> LocalBoxFuture<'_, Result<()>> {
        Box::pin(async {
            self.client.wait_ready().await?;
            crate::capability::service::snapshot(&self.client.application())
                .await?;
            Ok(())
        })
    }
    /// 当前真实 Run 的费用准入；Task 默认及租约由 Actor 权威读取。
    fn admit_model(
        &self,
        run: Id,
        input: u64,
        output: Option<usize>,
        retry: bool,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<Option<usize>>>>
    {
        Box::pin(async move {
            let (reply, receiver) = tokio::sync::oneshot::channel();
            self.client
                .tx
                .send(crate::coordinator::Input::AdmitTaskModel {
                    run,
                    input,
                    output,
                    retry,
                    reply,
                })
                .await
                .map_err(|_| composition_compat::Error::Closed)?;
            Ok(receiver.await.unwrap_or(Err(Error::Interrupted)))
        })
    }
    /// 提交可信 command，内层保留 CAS/状态/权限及落盘失败，不重放副作用
    fn command(&self, command: Command) -> LocalBoxFuture<'_, Result<Id>> {
        Box::pin(self.client.raw_command(command))
    }
    /// 读取当前内存业务快照并附当前目录/组件诊断，不承诺已持久化
    fn snapshot(&self) -> LocalBoxFuture<'_, Result<Snapshot>> {
        Box::pin(snapshot_with_catalog(&self.client))
    }
    /// 有界概览直接读取单写者计数，沿原受管调用保留授权。
    fn overview(&self) -> LocalBoxFuture<'_, Result<RuntimeOverview>> {
        Box::pin(self.client.raw_overview())
    }
    /// 在 caller 作用域导出有界事件流，TypedEffect 的 undo 撤销订阅
    fn subscribe(
        &self,
        caller: GuestContext,
    ) -> composition_compat::Result<TypedEffect<ObjectRef<EventStream>>> {
        export_events(&self.executor, caller, self.client.subscribe())
    }
}
impl tui_refresh::Backend for RuntimeCoordinator {
    fn refresh(
        &self,
        _caller: GuestContext,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<Snapshot>>> {
        Box::pin(async {
            if let Err(error) = self.prepare_snapshot_read().await {
                return Ok(Err(error));
            }
            Ok(async {
                let mut snapshot =
                    self.client.capture_snapshot(Input::TuiRefresh).await?;
                snapshot.catalog =
                    super::catalog::snapshot(&self.client.application())
                        .await?;
                Ok(snapshot)
            }
            .await)
        })
    }

    fn run(
        &self,
        caller: GuestContext,
        sequence: u64,
        id: Id,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<Run>>> {
        Box::pin(async move {
            let app = self.client.application();
            let host = app.execution_handle()?.local(self.executor.clone());
            tui_run::read(&host, &self.owner, &caller, async || {
                let (reply, receive) = tokio::sync::oneshot::channel();
                self.client
                    .tx
                    .send(Input::TuiRun {
                        sequence,
                        id,
                        reply,
                    })
                    .await
                    .map_err(|_| Error::Interrupted)?;
                receive.await.map_err(|_| Error::Interrupted)?
            })
            .await
        })
    }

    fn messages(
        &self,
        sequence: u64,
        agent: Id,
        offset: usize,
        limit: usize,
    ) -> LocalBoxFuture<'_, Result<Vec<Message>>> {
        Box::pin(async move {
            let (reply, receive) = tokio::sync::oneshot::channel();
            self.client
                .tx
                .send(Input::TuiMessages {
                    sequence,
                    agent,
                    offset,
                    limit,
                    reply,
                })
                .await
                .map_err(|_| Error::Interrupted)?;
            receive.await.map_err(|_| Error::Interrupted)?
        })
    }
}

/// 调用级事件订阅，落后必须重新取快照，不能静默跳过缺口
struct RuntimeEvents {
    events: Mutex<broadcast::Receiver<Event>>,
    cancel: CancellationToken,
}
impl EventBackend for RuntimeEvents {
    /// 唤醒取消等待；重复关闭安全，不关闭协调器本身
    fn close(&self) -> composition_compat::Result<()> {
        self.cancel.cancel();
        Ok(())
    }
    /// 等待下一事件；关闭、落后与中断通过内层明确错误返回
    fn next(&self) -> LocalBoxFuture<'_, Result<Event>> {
        Box::pin(next_event(&self.events, &self.cancel))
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
    client: ActorClient,
    done: Completion,
) -> Result<GuestContext> {
    let owner_slot = Rc::new(RefCell::new(None));
    let state_client = client.clone();
    application
        .install::<CoordinatorAssembly>(CoordinatorAssemblyInputs {
            client,
            done,
            owner_slot: owner_slot.clone(),
        })
        .await
        .map_err(bridge)?;

    let owner = owner_slot.borrow_mut().take().ok_or(Error::Interrupted)?;
    let sources = worker_snapshot::source(
        application,
        owner.clone(),
        state_client.clone(),
    )
    .await
    .map_err(bridge)?;
    let history_client = state_client.clone();
    let authority = composition_host::authority::Authority::new_typed::<
        Snapshot,
        _,
    >(sources, move |_| {
        let client = state_client.clone();
        Box::pin(async move {
            use composition_compat::ComponentValue;
            snapshot_with_catalog(&client)
                .await
                .map_err(foreign)?
                .into_value()
        })
    })
    .map_err(bridge)?;
    authority
        .install_facade(
            application,
            &owner,
            "coordinator",
            vec![ENGINE.into(), super::catalog::INTERFACE.into()],
        )
        .await
        .map_err(bridge)?;
    super::history_access::install(application, history_client).await?;
    Ok(owner)
}
#[derive(composition_host::Component)]
#[component(
    contracts = vec![
        engine_contract(),
        turn_query::TurnQuery::contract(),
        withdrawn_draft::contract(),
    ],
    initialize = initialize_coordinator,
    exports = export_assembly
)]
struct CoordinatorAssembly {
    #[inject(identity=super::journal::storage_identity())]
    _journal: super::journal::JournalServiceClient,
    #[inject]
    _workspace: super::workspace::WorkspaceServiceClient,
    #[input]
    client: ActorClient,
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
    Ok(vec![
        Rc::new(CoordinatorService::new(Rc::new(RuntimeCoordinator {
            client: instance.client.clone(),
            executor: executor.clone(),
            owner: owner.clone(),
        })))
        .export_owned(
            &executor,
            owner.core_owner(),
            engine_contract().interface,
        )?,
        turn_query::export(&executor, owner.clone(), instance.client.clone())?,
        withdrawn_draft::export(&executor, owner, instance.client.clone())?,
    ])
}

/// 关闭Actor的责任先登记到组件上；清理时沿已提交的Journal依赖完成最终落盘
async fn register_shutdown(
    owner: &GuestContext,
    executor: &LocalExecutor,
    client: ActorClient,
    done: Completion,
) -> composition_compat::Result<()> {
    let cleanup = executor.endpoint(move |_, _| {
        let client = client.clone();
        let done = done.clone();
        Box::pin(async move {
            Ok(Effect::new(
                Wire::Null,
                Box::new(move |context| {
                    Box::pin(shutdown_actor(client, done, context))
                }),
            ))
        })
    })?;
    owner.invoke(cleanup, Wire::Null).await?;
    Ok(())
}

async fn shutdown_actor(
    client: ActorClient,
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
    actor_cleanup_result(
        done.borrow()
            .clone()
            .ok_or(composition_compat::Error::Closed)?,
    )
}

fn actor_cleanup_result(
    done: crate::coordinator::ActorCompletion,
) -> composition_compat::Result<()> {
    done.cleanup_result.map_err(foreign)
}

#[cfg(test)]
mod completion_result_tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn business_failure_does_not_mask_real_cleanup_outcome(
            message in "[a-z一-龥]{1,32}",
        ) {
            let error = Error::Io(message);
            prop_assert!(actor_cleanup_result(
                crate::coordinator::ActorCompletion {
                    outcome: Err(error.clone()),
                    cleanup_result: Ok(()),
                },
            ).is_ok(), "业务错误不能替代资源收尾结果");
            for outcome in [Ok(()), Err(error.clone())] {
                let rejected = actor_cleanup_result(
                    crate::coordinator::ActorCompletion {
                        outcome,
                        cleanup_result: Err(error.clone()),
                    },
                );
                prop_assert!(matches!(rejected,
                    Err(composition_compat::Error::Script(message))
                        if message == error.to_string()));
            }
        }
    }
}

fn export_local_sources(
    executor: &LocalExecutor,
    owner: GuestContext,
    client: ActorClient,
) -> composition_compat::Result<Vec<Object>> {
    let backend = Rc::new(RuntimeCoordinator {
        client,
        executor: executor.clone(),
        owner: owner.clone(),
    });
    let coordinator = Rc::new(CoordinatorService::new(backend.clone()))
        .export(executor, owner.clone())?;
    let refresh = Rc::new(tui_refresh::TuiRefresh::new(backend))
        .export(executor, owner)?;
    Ok(vec![coordinator, refresh])
}

async fn snapshot_with_catalog(client: &ActorClient) -> Result<Snapshot> {
    let mut snapshot = client.raw_snapshot().await?;
    snapshot.catalog = super::catalog::snapshot(&client.application()).await?;
    Ok(snapshot)
}

/// 每次订阅有独立的接收游标和取消信号，生命周期归调用者作用域
fn export_events(
    executor: &LocalExecutor,
    caller: GuestContext,
    events: broadcast::Receiver<Event>,
) -> composition_compat::Result<TypedEffect<ObjectRef<EventStream>>> {
    let cancel = CancellationToken::new();
    let cleanup = cancel.clone();
    let object = Rc::new(EventStream::new(Rc::new(RuntimeEvents {
        events: Mutex::new(events),
        cancel,
    })))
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

async fn call<T, F, Fut>(client: &ActorClient, operation: F) -> Result<T>
where
    F: FnOnce(CoordinatorServiceClient) -> Fut,
    Fut: std::future::Future<Output = composition_compat::Result<Result<T>>>,
{
    client.wait_ready().await?;
    let application = client.application();
    let mut scope = application
        .scope("coordinator.client", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let mut object = scope.require(INTERFACE).await.map_err(bridge)?;
    if matches!(
        object.check_grants(),
        Err(composition_compat::Error::CapabilityRevoked)
    ) {
        scope.close().await.map_err(bridge)?;
        application
            .recover_revoked_authority("coordinator", INTERFACE)
            .await
            .map_err(bridge)?;
        scope = application
            .scope("coordinator.client.rebind", vec![INTERFACE.into()])
            .await
            .map_err(bridge)?;
        object = scope.require(INTERFACE).await.map_err(bridge)?;
    }
    let result = async {
        let service = CoordinatorServiceClient::new(object, scope.context())
            .map_err(bridge)?;
        operation(service).await.map_err(bridge)?
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|output| cleanup.map(|_| output))
}
pub(crate) async fn command(
    client: &ActorClient,
    command: Command,
) -> Result<Id> {
    call(
        client,
        |service| async move { service.command(command).await },
    )
    .await
}
pub(crate) async fn startup_roster(
    client: &ActorClient,
) -> Result<StartupRoster> {
    call(client, |service| async move {
        if let Err(error) = service.prepare_snapshot_read().await? {
            return Ok(Err(error));
        }
        Ok(client.raw_startup_roster().await)
    })
    .await
}

pub(crate) async fn snapshot(client: &ActorClient) -> Result<Snapshot> {
    // 组件调用继承实际caller；只有可信宿主入口复用根下的只读会话。
    if composition_compat::active_context().is_none() {
        return client.snapshot_reader.snapshot(client).await;
    }
    call(client, |service| async move { service.snapshot().await }).await
}

pub(crate) async fn overview(client: &ActorClient) -> Result<RuntimeOverview> {
    if composition_compat::active_context().is_none() {
        return client.snapshot_reader.overview(client).await;
    }
    call(client, |service| async move { service.overview().await }).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn generated_coordinator_and_event_stream_reject_previous_contracts() {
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
        assert_ne!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
        assert_ne!(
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
        assert!(matches!(
            next_event(&events, &cancel).await,
            Err(Error::Protocol(message))
                if message.starts_with("事件流需重新获取快照：")
        ));
    }

    #[tokio::test]
    async fn cancellation_wakes_waiters_and_takes_priority_over_queued_events()
    {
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
