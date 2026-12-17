//! UI的agent桥接组件；订阅泵归组件所有，关闭UI不会调用全局agent.shutdown
use super::desktop::DesktopSession;
use crate::input_queue::WithdrawnDraft;
use composition_compat::{
    Effect, ExportObject, GuestContext, LocalExecutor, Object, Value as Wire,
    component_interface,
};
use composition_host::Application;
use magumu_session_api::components::tui_refresh::{
    INTERFACE as TUI_REFRESH_INTERFACE, TuiRefresh, TuiRefreshClient,
};
use magumu_session_api::components::withdrawn_draft::{
    INTERFACE as WITHDRAWN_DRAFT_INTERFACE, WithdrawnDraftQueryClient,
};
use magumu_session_api::control::INTERFACE as SNAPSHOT_INTERFACE;
use magumu_session_api::control::{
    CoordinatorServiceClient, EventStreamClient,
};
use magumu_session_api::{Client, Command, Error, Event, Result, Snapshot};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::{cell::RefCell, rc::Rc};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
const INTERFACE: &str = "ui.agent_bridge/v2";
#[cfg(test)]
use composition_compat::Contract;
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
    ) -> composition_compat::Result<Result<magumu_session_api::Id>> {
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
                vec![magumu_session_api::control::INTERFACE.into()],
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
                        kind: magumu_session_api::EventKind::Changed,
                    });
                    tokio::task::yield_now().await;
                }
            },
            Err(_) => {
                let _ = events.send(Event {
                    sequence: u64::MAX,
                    kind: magumu_session_api::EventKind::Closed,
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
    snapshots: Rc<WorkerSnapshotReader>,
}
impl AgentBridge {
    /// 在Desktop根下安装桥接，先建立受管订阅再提供快照/命令入口
    pub async fn mount(desktop: &DesktopSession, _: &Client) -> Result<Self> {
        Self::mount_local(desktop).await
    }
    /// 从UI本地Application装配桥接，通过共享core访问Agent服务。
    pub async fn mount_local(desktop: &DesktopSession) -> Result<Self> {
        let application = desktop.application();
        if application
            .workers()
            .is_none_or(|workers| workers.is_empty())
        {
            return Err(Error::Configuration(
                "UI快照读取需要已配置的worker域".into(),
            ));
        }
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
        let snapshots =
            WorkerSnapshotReader::mount(&application, &desktop.root_context())
                .await
                .map_err(bridge)?;
        Ok(Self {
            scope,
            client,
            events,
            service,
            snapshots: Rc::new(snapshots),
        })
    }
    /// 订阅有界事件广播；Lagged后调用者须读取权威快照重新同步
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }
    /// 读取协调器权威快照；组件边界错误转Protocol，业务错误保留
    pub async fn snapshot(&self) -> Result<Snapshot> {
        self.snapshots.snapshot().await
    }
    pub(crate) async fn refresh(&self) -> Result<Snapshot> {
        self.snapshots.read(true).await
    }
    pub(crate) async fn withdrawn_draft(
        &self,
        id: magumu_session_api::Id,
    ) -> Result<WithdrawnDraft> {
        let scope = self
            .scope
            .application()
            .scope_in(
                &self.scope.context(),
                "ui.agent.withdrawn_draft",
                vec![WITHDRAWN_DRAFT_INTERFACE.into()],
            )
            .await
            .map_err(bridge)?;
        let result = async {
            let object = scope
                .require(WITHDRAWN_DRAFT_INTERFACE)
                .await
                .map_err(bridge)?;
            let query = WithdrawnDraftQueryClient::new(object, scope.context())
                .map_err(bridge)?;
            query.read(id).await.map_err(bridge)?
        }
        .await;
        let cleanup = scope.close().await.map_err(bridge);
        result.and_then(|draft| cleanup.map(|_| draft))
    }
    /// 转交业务命令并等待协调器确认，返回业务身份，不乐观修改UI副本
    pub async fn command(
        &self,
        command: Command,
    ) -> Result<magumu_session_api::Id> {
        self.client.command(command).await.map_err(bridge)?
    }
    /// 先关闭客户端Scope再退役桥接服务，关闭事件泵，不关闭agent运行时
    pub async fn close(self) -> Result<()> {
        self.snapshots.close().await?;
        self.scope.close().await.map_err(bridge)?;
        self.service.retire().await.map_err(bridge)
    }
}

struct WorkerSnapshotReader {
    scope: composition_host::Scope,
    dispatcher: composition_compat::LocalDispatcher,
    reading: std::sync::Arc<tokio::sync::Mutex<()>>,
    handle: composition_host::ExecutionHandle,
    session: Arc<tokio::sync::Mutex<Option<WorkerSession>>>,
    closed: Arc<AtomicBool>,
}

struct WorkerSession {
    scope: composition_host::ExecutionScope,
    object: Object,
    service: CoordinatorServiceClient,
}

pub(super) fn refresh_requirements()
-> Vec<composition_compat::Requirement<String>> {
    vec![
        composition_compat::Requirement::required(SNAPSHOT_INTERFACE.into()),
        composition_compat::Requirement::optional(TUI_REFRESH_INTERFACE.into()),
    ]
}

pub(super) fn declare_refresh(
    application: &Application,
) -> composition_compat::Result<()> {
    application
        .interfaces()
        .declare_contract(TuiRefresh::contract())?;
    Ok(())
}

pub(super) async fn refresh_client(
    context: GuestContext,
    coordinator: &Object,
) -> composition_compat::Result<Option<TuiRefreshClient>> {
    let Some(refresh) = context
        .require_optional_object(TUI_REFRESH_INTERFACE)
        .await?
    else {
        return Ok(None);
    };
    if refresh.owner_identity() != coordinator.owner_identity() {
        return Ok(None);
    }
    TuiRefreshClient::new(refresh, context).map(Some)
}

pub(super) async fn read_run(
    application: &Application,
    root: &GuestContext,
    sequence: u64,
    id: magumu_session_api::Id,
) -> Result<magumu_session_api::Run> {
    declare_refresh(application).map_err(run_read_error)?;
    let scope = application
        .scope_in_with_requirements(
            root,
            "ui.content.run",
            refresh_requirements(),
        )
        .await
        .map_err(run_read_error)?;
    let result = async {
        let coordinator = scope
            .require(SNAPSHOT_INTERFACE)
            .await
            .map_err(run_read_error)?;
        let refresh = refresh_client(scope.context(), &coordinator)
            .await
            .map_err(run_read_error)?
            .ok_or(Error::Recovery(
                magumu_session_api::RecoveryError::SourceChanged,
            ))?;
        refresh.run(sequence, id).await.map_err(run_read_error)?
    }
    .await;
    let cleanup = scope.close().await.map_err(run_read_error);
    result.and_then(|run| cleanup.map(|_| run))
}

fn run_read_error(error: composition_compat::Error) -> Error {
    match error {
        composition_compat::Error::CapabilityRevoked => {
            Error::PermissionDenied("Run读取授权已撤销".into())
        }
        composition_compat::Error::Closed => Error::Interrupted,
        error if stale_session(&error) => {
            Error::Recovery(magumu_session_api::RecoveryError::SourceChanged)
        }
        error => bridge(error),
    }
}

fn stale_session(error: &composition_compat::Error) -> bool {
    matches!(
        error,
        composition_compat::Error::Core(
            composition_core::Error::StaleActivation
                | composition_core::Error::TargetChanged
        )
    )
}

impl WorkerSession {
    async fn open(
        host: &composition_host::LocalHost,
        parent: &GuestContext,
    ) -> composition_compat::Result<Self> {
        let scope = host
            .scope_in_with_requirements(
                parent,
                "ui.agent.snapshot.session",
                refresh_requirements(),
            )
            .await?;
        let bound = async {
            let object = scope.require(SNAPSHOT_INTERFACE).await?;
            let service =
                CoordinatorServiceClient::new(object.clone(), scope.context())?;
            Ok::<_, composition_compat::Error>((object, service))
        }
        .await;
        match bound {
            Ok((object, service)) => Ok(Self {
                scope,
                object,
                service,
            }),
            Err(error) => {
                scope.close().await?;
                Err(error)
            }
        }
    }

    async fn read(
        &self,
        display_only: bool,
    ) -> composition_compat::Result<Result<Snapshot>> {
        if !display_only {
            return self.service.snapshot().await;
        }
        let client = refresh_client(self.scope.context(), &self.object)
            .await?
            .ok_or_else(|| {
                composition_compat::Error::InvalidOperation(format!(
                    "协调器缺少同一所有者的展示投影 {TUI_REFRESH_INTERFACE}"
                ))
            })?;
        client.refresh().await
    }

    async fn check(&self) -> composition_compat::Result<()> {
        self.object.check_grants()?;
        let _caller = self.scope.context().core_owner().pin_live().await?;
        let _target = self.object.pin_live_owner().await?;
        Ok(())
    }

    async fn close(self) -> composition_compat::Result<()> {
        let Self {
            scope,
            object,
            service,
        } = self;
        drop(service);
        drop(object);
        scope.close().await
    }
}

async fn read_worker_session(
    host: &composition_host::LocalHost,
    parent: &GuestContext,
    session: &tokio::sync::Mutex<Option<WorkerSession>>,
    closed: &AtomicBool,
    display_only: bool,
) -> composition_compat::Result<Result<Snapshot>> {
    let mut session = session.lock().await;
    for attempt in 0..2 {
        if closed.load(Ordering::Acquire) {
            return Err(composition_compat::Error::Closed);
        }
        if session.is_none() {
            *session = Some(WorkerSession::open(host, parent).await?);
        }
        let current = session.as_ref().unwrap();
        let result = match current.check().await {
            Ok(()) => current.read(display_only).await,
            Err(error) => Err(error),
        };
        match result {
            Err(error) if attempt == 0 && stale_session(&error) => {
                session.take().unwrap().close().await?;
            }
            result => return result,
        }
    }
    unreachable!("只读会话最多执行两次")
}

/// Fetch the initial display state on the same worker path as refresh.
pub(super) async fn initial_display(
    desktop: &DesktopSession,
) -> Result<Snapshot> {
    let reader = WorkerSnapshotReader::mount(
        &desktop.application(),
        &desktop.root_context(),
    )
    .await
    .map_err(bridge)?;
    let snapshot = reader.read(true).await;
    let cleanup = reader.close().await;
    snapshot.and_then(|snapshot| cleanup.map(|()| snapshot))
}

impl WorkerSnapshotReader {
    async fn mount(
        application: &Application,
        parent: &GuestContext,
    ) -> composition_compat::Result<Self> {
        fn assert_send<T: Send>() {}
        assert_send::<Snapshot>();
        assert_send::<WorkerSession>();
        declare_refresh(application)?;
        let domain = application
            .workers()
            .and_then(|domains| domains.into_iter().next())
            .ok_or(composition_compat::Error::Closed)?;
        let scope = application
            .scope_in(parent, "ui.agent.worker_snapshot", vec![])
            .await?;
        Ok(Self {
            scope,
            dispatcher: domain.dispatcher(),
            reading: Default::default(),
            handle: application.execution_handle()?,
            session: Default::default(),
            closed: Default::default(),
        })
    }

    async fn snapshot(&self) -> Result<Snapshot> {
        self.read(false).await
    }

    async fn read(&self, display_only: bool) -> Result<Snapshot> {
        if self.closed.load(Ordering::Acquire) {
            return Err(bridge(composition_compat::Error::Closed));
        }
        let reading = self.reading.clone().lock_owned().await;
        let (send, receive) = tokio::sync::oneshot::channel();
        let caller = self.scope.context();
        let worker_caller = caller.clone();
        let handle = self.handle.clone();
        let session = self.session.clone();
        let closed = self.closed.clone();
        caller
            .execute(self.dispatcher.clone(), move |executor| {
                Box::pin(async move {
                    // 已接受工厂持有许可；UI观察者取消后仍维持单次在途读取。
                    let _reading = reading;
                    let host = handle.local(executor);
                    let result = read_worker_session(
                        &host,
                        &worker_caller,
                        &session,
                        &closed,
                        display_only,
                    )
                    .await;
                    let _ = send.send(result);
                    Ok(Effect::read(Wire::Null))
                })
            })
            .await
            .map_err(bridge)?;
        receive
            .await
            .map_err(|_| Error::Interrupted)?
            .map_err(bridge)?
    }

    async fn close(&self) -> Result<()> {
        self.closed.store(true, Ordering::Release);
        let session = self.session.clone();
        self.scope
            .context()
            .execute(self.dispatcher.clone(), move |_| {
                Box::pin(async move {
                    let current = session.lock().await.take();
                    if let Some(current) = current {
                        current.close().await?;
                    }
                    Ok(Effect::read(Wire::Null))
                })
            })
            .await
            .map_err(bridge)?;
        self.scope.clone().close().await.map_err(bridge)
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
    use composition_compat::{ComponentValue, InterfaceId, Method, Shape};
    use magumu_session_api::control::CoordinatorService;
    use std::{collections::BTreeMap, sync::atomic::AtomicUsize};

    fn snapshot_reply(sequence: u64) -> composition_compat::Result<Effect> {
        Ok(Effect::read(
            Result::<Snapshot>::Ok(Snapshot {
                sequence,
                ..Default::default()
            })
            .into_value()?,
        ))
    }

    async fn provide_display(
        application: &Application,
        parent: &GuestContext,
        sequence: u64,
        full_reads: Arc<AtomicUsize>,
    ) -> composition_core::FiberId {
        application
            .provide_bundle_in(
                parent,
                vec![CoordinatorService::contract(), TuiRefresh::contract()],
                vec![],
                move |owner, executor| {
                    let full_reads = full_reads.clone();
                    Box::pin(async move {
                        let coordinator = Object::export(
                            &executor,
                            owner.clone(),
                            CoordinatorService::contract(),
                            move |_, method, _| {
                                assert_eq!(method, "snapshot");
                                full_reads.fetch_add(1, Ordering::Relaxed);
                                Box::pin(
                                    async move { snapshot_reply(sequence) },
                                )
                            },
                        )?;
                        let refresh = Object::export(
                            &executor,
                            owner,
                            TuiRefresh::contract(),
                            move |_, method, _| {
                                assert_eq!(method, "refresh");
                                Box::pin(
                                    async move { snapshot_reply(sequence) },
                                )
                            },
                        )?;
                        Ok(vec![coordinator, refresh])
                    })
                },
            )
            .await
            .unwrap()
    }

    async fn provide_snapshot(
        application: &Application,
        sequence: u64,
    ) -> composition_host::Service {
        let domain = application.workers().unwrap().remove(0);
        application
            .provide_on(
                &domain,
                CoordinatorService::contract(),
                vec![],
                move |owner, executor| {
                    Box::pin(async move {
                        Object::export(
                            &executor,
                            owner,
                            CoordinatorService::contract(),
                            move |_, method, _| {
                                Box::pin(async move {
                                    assert_eq!(method, "snapshot");
                                    snapshot_reply(sequence)
                                })
                            },
                        )
                    })
                },
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn same_worker_reader_rebinds_after_replace_and_stays_closed() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let application = Application::new();
                application.start().await.unwrap();
                application
                    .configure_execution(composition_host::ExecutionSettings {
                        workers: 1,
                        ..Default::default()
                    })
                    .await
                    .unwrap();
                let parent = application
                    .scope("reader.test.parent", vec![])
                    .await
                    .unwrap();
                let full_reads = Arc::new(AtomicUsize::new(0));
                let service = provide_display(
                    &application,
                    &parent.context(),
                    17,
                    full_reads.clone(),
                )
                .await;
                let reader = WorkerSnapshotReader::mount(
                    &application,
                    &parent.context(),
                )
                .await
                .unwrap();
                assert_eq!(reader.read(true).await.unwrap().sequence, 17);
                let old_session =
                    reader.session.lock().await.as_ref().unwrap().scope.id();
                application.retire(service).await.unwrap();
                let replacement = provide_display(
                    &application,
                    &parent.context(),
                    29,
                    full_reads.clone(),
                )
                .await;
                assert_eq!(reader.read(true).await.unwrap().sequence, 29);
                assert_eq!(full_reads.load(Ordering::Relaxed), 0);
                assert_eq!(reader.snapshot().await.unwrap().sequence, 29);
                assert_eq!(full_reads.load(Ordering::Relaxed), 1);
                {
                    let mounted = reader.session.lock().await;
                    let current = mounted.as_ref().unwrap();
                    assert_ne!(current.scope.id(), old_session);
                    let context = current.scope.context();
                    let grant = composition_compat::CapabilityGrant::default();
                    let guarded =
                        context.interfaces().guarded(grant.clone()).unwrap();
                    grant.revoke();
                    assert!(matches!(
                        refresh_client(
                            context.with_interfaces(guarded),
                            &current.object,
                        )
                        .await,
                        Err(composition_compat::Error::CapabilityRevoked)
                    ));
                }
                reader.close().await.unwrap();
                assert!(reader.closed.load(Ordering::Acquire));
                assert!(reader.session.lock().await.is_none());
                assert!(matches!(
                    reader.snapshot().await,
                    Err(Error::Protocol(_))
                ));
                assert!(reader.session.lock().await.is_none());
                application.retire(replacement).await.unwrap();
                parent.close().await.unwrap();
                application.shutdown().await.unwrap();
            })
            .await;
    }
    #[tokio::test]
    async fn refresh_rejects_absent_or_different_owner_projection() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let application = Application::new();
                application.start().await.unwrap();
                application
                    .configure_execution(composition_host::ExecutionSettings {
                        workers: 1,
                        ..Default::default()
                    })
                    .await
                    .unwrap();
                let coordinator = provide_snapshot(&application, 17).await;
                let parent = application
                    .scope("reader.test.parent", vec![])
                    .await
                    .unwrap();

                for with_unrelated_refresh in [false, true] {
                    let unrelated = if with_unrelated_refresh {
                        Some(
                            application
                                .provide(
                                    TuiRefresh::contract(),
                                    |owner, executor| {
                                        Box::pin(async move {
                                            Object::export(
                                                &executor,
                                                owner,
                                                TuiRefresh::contract(),
                                                |_, _, _| {
                                                    Box::pin(async {
                                                        snapshot_reply(999)
                                                    })
                                                },
                                            )
                                        })
                                    },
                                )
                                .await
                                .unwrap(),
                        )
                    } else {
                        None
                    };
                    let reader = WorkerSnapshotReader::mount(
                        &application,
                        &parent.context(),
                    )
                    .await
                    .unwrap();
                    assert!(matches!(
                        reader.read(true).await,
                        Err(Error::Protocol(message))
                            if message.contains("InvalidOperation")
                                && message.contains(TUI_REFRESH_INTERFACE)
                    ));
                    assert_eq!(reader.snapshot().await.unwrap().sequence, 17);
                    reader.close().await.unwrap();
                    if let Some(unrelated) = unrelated {
                        unrelated.retire().await.unwrap();
                    }
                }

                coordinator.retire().await.unwrap();
                parent.close().await.unwrap();
                application.shutdown().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn worker_snapshot_decodes_off_ui_and_pending_read_keeps_ui_running()
    {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        tokio::task::LocalSet::new()
            .run_until(async {
                let application = Application::new();
                application.start().await.unwrap();
                application
                    .configure_execution(composition_host::ExecutionSettings {
                        workers: 1,
                        ..Default::default()
                    })
                    .await
                    .unwrap();
                let domain = application.workers().unwrap().remove(0);
                let ui_thread = std::thread::current().id();
                let worker_thread = domain.thread_id();
                let (entered, started) = tokio::sync::oneshot::channel();
                let (release, blocked) = tokio::sync::oneshot::channel();
                let gate =
                    Arc::new(tokio::sync::Mutex::new(Some((entered, blocked))));
                let factory_gate = gate.clone();
                let finished = Arc::new(AtomicBool::new(false));
                let completed = finished.clone();
                let service = application
                    .provide_on(
                        &domain,
                        CoordinatorService::contract(),
                        vec![],
                        move |owner, executor| {
                            let gate = factory_gate.clone();
                            let completed = completed.clone();
                            Box::pin(async move {
                                Object::export(
                                    &executor,
                                    owner,
                                    CoordinatorService::contract(),
                                    move |_, method, _| {
                                        let gate = gate.clone();
                                        let completed = completed.clone();
                                        Box::pin(async move {
                                            assert_eq!(method, "snapshot");
                                            assert_eq!(
                                                std::thread::current().id(),
                                                worker_thread
                                            );
                                            assert_ne!(
                                                std::thread::current().id(),
                                                ui_thread
                                            );
                                            let (entered, blocked) = gate
                                                .lock()
                                                .await
                                                .take()
                                                .unwrap();
                                            let _ = entered.send(());
                                            blocked.await.unwrap();
                                            completed
                                                .store(true, Ordering::Release);
                                            let snapshot = Snapshot {
                                                sequence: 73,
                                                ..Default::default()
                                            };
                                            Ok(Effect::read(
                                                Result::<Snapshot>::Ok(
                                                    snapshot,
                                                )
                                                .into_value()?,
                                            ))
                                        })
                                    },
                                )
                            })
                        },
                    )
                    .await
                    .unwrap();
                let scope =
                    application.scope("snapshot.test", vec![]).await.unwrap();
                let reader = Rc::new(
                    WorkerSnapshotReader::mount(&application, &scope.context())
                        .await
                        .unwrap(),
                );
                let observer = reader.clone();
                let reading = tokio::task::spawn_local(async move {
                    observer.snapshot().await.map(|snapshot| snapshot.sequence)
                });
                started.await.unwrap();
                let input_and_draw = tokio::task::spawn_local(async move {
                    tokio::task::yield_now().await;
                    assert_eq!(std::thread::current().id(), ui_thread);
                    2
                });
                assert_eq!(input_and_draw.await.unwrap(), 2);
                assert!(!reading.is_finished());
                assert!(!finished.load(Ordering::Acquire));
                release.send(()).unwrap();
                assert_eq!(reading.await.unwrap().unwrap(), 73);
                assert!(finished.load(Ordering::Acquire));
                finished.store(false, Ordering::Release);
                let (entered, started) = tokio::sync::oneshot::channel();
                let (release, blocked) = tokio::sync::oneshot::channel();
                *gate.lock().await = Some((entered, blocked));
                let observer = reader.clone();
                let cancelled = tokio::task::spawn_local(async move {
                    observer.snapshot().await
                });
                started.await.unwrap();
                cancelled.abort();
                assert!(cancelled.await.unwrap_err().is_cancelled());
                let closing_reader = reader.clone();
                let closing = tokio::task::spawn_local(async move {
                    closing_reader.close().await
                });
                tokio::task::yield_now().await;
                assert!(!closing.is_finished());
                assert!(!finished.load(Ordering::Acquire));
                release.send(()).unwrap();
                closing.await.unwrap().unwrap();
                assert!(finished.load(Ordering::Acquire));
                assert!(matches!(
                    reader.snapshot().await,
                    Err(Error::Protocol(_))
                ));
                assert!(reader.session.lock().await.is_none());
                service.retire().await.unwrap();
                scope.close().await.unwrap();
                application.shutdown().await.unwrap();
            })
            .await;
    }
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
        previous.interface.major = 2;
        previous.methods.get_mut("command").unwrap().arguments =
            vec![Command::shape(&mut previous.types)];
        previous.methods.get_mut("command").unwrap().output =
            Result::<magumu_session_api::Id>::shape(&mut previous.types);
        previous.methods.get_mut("snapshot").unwrap().output =
            Result::<Snapshot>::shape(&mut previous.types);
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
