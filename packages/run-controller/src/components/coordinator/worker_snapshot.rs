//! 默认协调器源在工作域编码快照；主域relay只转交小型读取请求。
use super::*;
use composition_compat::component_interface;
use composition_host::LocalHost;
use tokio::sync::{mpsc, oneshot};

use crate::coordinator::{
    Input,
    snapshot_export::{self, ExportCapture},
};
use magumu_session_api::Message;

enum ReadRequest {
    Snapshot(oneshot::Sender<Snapshot>),
    Export(oneshot::Sender<ExportCapture>),
    Refresh(oneshot::Sender<Snapshot>),
    Run {
        sequence: u64,
        id: Id,
        reply: oneshot::Sender<Result<tui_run::RunCapture>>,
    },
    Messages {
        sequence: u64,
        agent: Id,
        offset: usize,
        limit: usize,
        reply: oneshot::Sender<Result<Vec<Message>>>,
    },
}

impl From<ReadRequest> for Input {
    fn from(request: ReadRequest) -> Self {
        match request {
            ReadRequest::Snapshot(reply) => Self::Snapshot(reply),
            ReadRequest::Export(reply) => Self::ExportSnapshot(reply),
            ReadRequest::Refresh(reply) => Self::TuiRefresh(reply),
            ReadRequest::Run {
                sequence,
                id,
                reply,
            } => Self::TuiRun {
                sequence,
                id,
                reply,
            },
            ReadRequest::Messages {
                sequence,
                agent,
                offset,
                limit,
                reply,
            } => Self::TuiMessages {
                sequence,
                agent,
                offset,
                limit,
                reply,
            },
        }
    }
}
type Relay = mpsc::Sender<ReadRequest>;

struct WorkerCoordinator {
    relay: Relay,
    backend: CoordinatorServiceClient,
    host: LocalHost,
    owner: GuestContext,
    executor: LocalExecutor,
    events: broadcast::Receiver<Event>,
    cold_export: bool,
    #[cfg(test)]
    owner_thread: std::thread::ThreadId,
}

#[component_interface(namespace = "agent", name = "coordinator", version = 7)]
impl WorkerCoordinator {
    pub async fn prepare_snapshot_read(
        &self,
        caller: GuestContext,
    ) -> composition_compat::Result<Result<()>> {
        self.backend
            .in_context(caller)
            .prepare_snapshot_read()
            .await
    }

    pub async fn admit_model(
        &self,
        caller: GuestContext,
        run: Id,
        input: u64,
        output: Option<usize>,
        retry: bool,
    ) -> composition_compat::Result<Result<Option<usize>>> {
        self.backend
            .in_context(caller)
            .admit_model(run, input, output, retry)
            .await
    }

    pub async fn command(
        &self,
        caller: GuestContext,
        command: Command,
    ) -> composition_compat::Result<Result<Id>> {
        self.backend.in_context(caller).command(command).await
    }

    pub async fn snapshot(
        &self,
        caller: GuestContext,
    ) -> composition_compat::Result<Result<Snapshot>> {
        #[cfg(test)]
        assert_eq!(std::thread::current().id(), self.owner_thread);
        if let Err(error) = self.prepare_snapshot_read(caller.clone()).await? {
            return Ok(Err(error));
        }
        if !self.cold_export {
            return Ok(self.read(ReadRequest::Snapshot).await);
        }
        let result = async {
            let mut snapshot =
                snapshot_export::read(&self.host, Some(&self.owner), || {
                    self.capture(ReadRequest::Export)
                })
                .await?;
            snapshot.catalog = self.catalog().await?;
            snapshot_export::check_caller(&caller).await?;
            Ok(snapshot)
        }
        .await;
        Ok(result)
    }

    pub async fn overview(
        &self,
        caller: GuestContext,
    ) -> composition_compat::Result<Result<RuntimeOverview>> {
        self.backend.in_context(caller).overview().await
    }

    pub fn subscribe(
        &self,
        caller: GuestContext,
    ) -> composition_compat::Result<TypedEffect<ObjectRef<EventStream>>> {
        export_events(&self.executor, caller, self.events.resubscribe())
    }
}

impl tui_refresh::Backend for WorkerCoordinator {
    fn refresh(
        &self,
        caller: GuestContext,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<Snapshot>>> {
        Box::pin(async move {
            if let Err(error) = self.prepare_snapshot_read(caller).await? {
                return Ok(Err(error));
            }
            Ok(self.read(ReadRequest::Refresh).await)
        })
    }

    fn run(
        &self,
        caller: GuestContext,
        sequence: u64,
        id: Id,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<Run>>> {
        Box::pin(async move {
            tui_run::read(&self.host, &self.owner, &caller, async || {
                let (reply, receive) = oneshot::channel();
                self.relay
                    .send(ReadRequest::Run {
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
            let (reply, receive) = oneshot::channel();
            self.relay
                .send(ReadRequest::Messages {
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

impl WorkerCoordinator {
    async fn read(
        &self,
        request: fn(oneshot::Sender<Snapshot>) -> ReadRequest,
    ) -> Result<Snapshot> {
        let mut snapshot = self.capture(request).await?;
        snapshot.catalog = self.catalog().await?;
        Ok(snapshot)
    }

    async fn capture<T>(
        &self,
        request: fn(oneshot::Sender<T>) -> ReadRequest,
    ) -> Result<T> {
        let (send, receive) = oneshot::channel();
        self.relay
            .send(request(send))
            .await
            .map_err(|_| Error::Interrupted)?;
        receive.await.map_err(|_| Error::Interrupted)
    }

    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let scope = self
            .host
            .scope_in(
                &self.owner,
                "coordinator.worker.catalog",
                vec![super::super::catalog::INTERFACE.into()],
            )
            .await
            .map_err(bridge)?;
        let result = async {
            let object = scope
                .require(super::super::catalog::INTERFACE)
                .await
                .map_err(bridge)?;
            let service = super::super::catalog::CatalogServiceClient::new(
                object,
                scope.context(),
            )
            .map_err(bridge)?;
            let specs = service.snapshot().await.map_err(bridge)?;
            for spec in &specs {
                crate::tools::validate_spec(spec)?;
            }
            Ok(specs)
        }
        .await;
        let cleanup = scope.close().await.map_err(bridge);
        result.and_then(|specs| cleanup.map(|_| specs))
    }
}

async fn pump(
    mut requests: mpsc::Receiver<ReadRequest>,
    actor: mpsc::Sender<crate::coordinator::Input>,
    stop: CancellationToken,
) {
    loop {
        let request = tokio::select! {
            biased;
            _ = stop.cancelled() => break,
            request = requests.recv() => match request {
                Some(request) => request,
                None => break,
            },
        };
        tokio::select! {
            biased;
            _ = stop.cancelled() => break,
            result = actor.send(request.into()) => {
                if result.is_err() { break; }
            },
        }
    }
    // 丢弃排队reply唤醒接收方；已交给Actor的读取由原调用租约排空。
    requests.close();
}

async fn relay(
    owner: &GuestContext,
    executor: &LocalExecutor,
    actor: mpsc::Sender<crate::coordinator::Input>,
) -> composition_compat::Result<Relay> {
    let (send, receive) = mpsc::channel(1);
    let stop = CancellationToken::new();
    let task = tokio::task::spawn_local(pump(receive, actor, stop.clone()));
    let task = Rc::new(RefCell::new(Some(task)));
    let cleanup = executor.endpoint(move |_, _| {
        let task = task.clone();
        let stop = stop.clone();
        Box::pin(async move {
            Ok(Effect::new(
                Wire::Null,
                Box::new(move |_| {
                    Box::pin(async move {
                        stop.cancel();
                        let task = task.borrow_mut().take();
                        if let Some(task) = task {
                            task.await.map_err(foreign)?;
                        }
                        Ok(())
                    })
                }),
            ))
        })
    })?;
    owner.invoke(cleanup, Wire::Null).await?;
    Ok(send)
}

pub(super) async fn source(
    application: &Application,
    owner: GuestContext,
    client: Client,
) -> composition_compat::Result<Vec<Object>> {
    fn assert_send<T: Send>() {}
    assert_send::<Snapshot>();
    assert_send::<Relay>();
    let Some(domain) = application
        .workers()
        .and_then(|domains| domains.into_iter().next())
    else {
        return export_local_sources(&application.executor(), owner, client);
    };
    let executor = application.executor();
    let relay = relay(&owner, &executor, client.tx.clone()).await?;
    let engine =
        Rc::new(CoordinatorService::new(Rc::new(RuntimeCoordinator {
            client: client.clone(),
            executor: executor.clone(),
            owner: owner.clone(),
        })))
        .export_owned(
            &executor,
            owner.core_owner(),
            engine_contract().interface,
        )?;
    let handle = application.execution_handle()?;
    let events = client.subscribe();
    let cold_export = client.uses_cold_export();
    let worker_owner = owner.clone();
    #[cfg(test)]
    let owner_thread = domain.thread_id();
    let source = owner
        .execute(domain.dispatcher(), move |executor| {
            Box::pin(async move {
                let host = handle.local(executor.clone());
                let backend = CoordinatorServiceClient::new_at(
                    engine,
                    worker_owner.clone(),
                    engine_contract().interface,
                )?;
                let source = Rc::new(WorkerCoordinator {
                    relay,
                    backend,
                    host,
                    owner: worker_owner.clone(),
                    executor: executor.clone(),
                    events,
                    cold_export,
                    #[cfg(test)]
                    owner_thread,
                });
                let refresh =
                    Rc::new(tui_refresh::TuiRefresh::new(source.clone()))
                        .export(&executor, worker_owner.clone())?;
                let coordinator = source.export(&executor, worker_owner)?;
                Ok(Effect::read(Wire::List(vec![
                    Wire::Object(coordinator),
                    Wire::Object(refresh),
                ])))
            })
        })
        .await?;
    let Wire::List(sources) = source else {
        return Err(composition_compat::Error::ValueType("协调器工作域源列表"));
    };
    sources
        .into_iter()
        .map(|source| match source {
            Wire::Object(source) => Ok(source),
            _ => {
                Err(composition_compat::Error::ValueType("协调器工作域源对象"))
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::ComponentValue;
    #[test]
    fn worker_source_keeps_public_coordinator_contract() {
        assert_eq!(
            WorkerCoordinator::contract().fingerprint().unwrap(),
            super::super::contract().fingerprint().unwrap()
        );
    }

    #[tokio::test]
    async fn relay_cancellation_releases_reply_when_actor_queue_is_full() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let (actor, _actor_requests) = mpsc::channel(1);
                let (queued, _reply) = oneshot::channel();
                assert!(
                    actor
                        .send(crate::coordinator::Input::Snapshot(queued))
                        .await
                        .is_ok()
                );
                let (requests, receive) = mpsc::channel(1);
                let (reply, result) = oneshot::channel();
                assert!(
                    requests.send(ReadRequest::Snapshot(reply)).await.is_ok()
                );
                let stop = CancellationToken::new();
                let task = tokio::task::spawn_local(pump(
                    receive,
                    actor,
                    stop.clone(),
                ));
                tokio::task::yield_now().await;
                stop.cancel();
                tokio::time::timeout(std::time::Duration::from_secs(5), task)
                    .await
                    .unwrap()
                    .unwrap();
                assert!(result.await.is_err());
                assert!(requests.is_closed());
            })
            .await;
    }

    #[tokio::test]
    async fn headless_without_workers_keeps_original_snapshot() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let app = Application::new();
                let client = crate::start_in_application(
                    app.clone(),
                    crate::AgentSettings::demo(),
                    std::collections::BTreeMap::from([(
                        "demo".into(),
                        Rc::new(crate::DemoModel) as Rc<dyn crate::Model>,
                    )]),
                    crate::Tools::in_application(app.clone()),
                    crate::Journal::memory(),
                    Snapshot::default(),
                )
                .unwrap()
                .runtime;
                client.snapshot().await.unwrap();
                assert!(app.workers().is_none_or(|workers| workers.is_empty()));
                app.shutdown().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn real_worker_source_reads_while_public_authority_is_frozen_and_replaced()
     {
        tokio::task::LocalSet::new()
            .run_until(async {
                let app = Application::new();
                app.start().await.unwrap();
                app.configure_execution(composition_host::ExecutionSettings {
                    workers: 1,
                    ..Default::default()
                })
                .await
                .unwrap();
                let client = crate::start_in_application(
                    app.clone(),
                    crate::AgentSettings::demo(),
                    std::collections::BTreeMap::from([(
                        "demo".into(),
                        Rc::new(crate::DemoModel) as Rc<dyn crate::Model>,
                    )]),
                    crate::Tools::in_application(app.clone()),
                    crate::Journal::memory(),
                    Snapshot::default(),
                )
                .unwrap()
                .runtime;
                client.wait_ready().await.unwrap();
                let domain = app.workers().unwrap().remove(0);
                let protocol =
                    composition_host::authority::Authority::contract(
                        "coordinator",
                    )
                    .interface
                    .key();
                let scope = app
                    .scope(
                        "coordinator.freeze.test",
                        vec![super::super::INTERFACE.into(), protocol.clone()],
                    )
                    .await
                    .unwrap();
                let authority = scope.require(&protocol).await.unwrap();
                let status =
                    composition_host::authority::AuthorityStatus::from_value(
                        scope.call(&authority, "status", vec![]).await.unwrap(),
                    )
                    .unwrap();
                scope
                    .call(
                        &authority,
                        "quiesce",
                        vec![status.revision.into_value().unwrap()],
                    )
                    .await
                    .unwrap();
                let object =
                    scope.require(super::super::INTERFACE).await.unwrap();
                let public =
                    CoordinatorServiceClient::new(object, scope.context())
                        .unwrap();
                tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    public.snapshot(),
                )
                .await
                .unwrap()
                .unwrap()
                .unwrap();
                drop(public);
                drop(authority);
                scope.close().await.unwrap();

                let previous = app
                    .provider(super::super::INTERFACE)
                    .await
                    .unwrap()
                    .unwrap();
                app.retire(previous.fiber).await.unwrap();
                let replacement = app
                    .provide(super::super::contract(), |owner, executor| {
                        Box::pin(async move {
                            Object::export(
                                &executor,
                                owner,
                                super::super::contract(),
                                |_, method, _| {
                                    Box::pin(async move {
                                        assert_eq!(method, "snapshot");
                                        Ok(Effect::read(
                                            Result::<Snapshot>::Ok(Snapshot {
                                                sequence: 9182,
                                                ..Default::default()
                                            })
                                            .into_value()?,
                                        ))
                                    })
                                },
                            )
                        })
                    })
                    .await
                    .unwrap();
                let scope = app
                    .scope(
                        "coordinator.replacement.test",
                        vec![super::super::INTERFACE.into()],
                    )
                    .await
                    .unwrap();
                let context = scope.context();
                let worker_caller = context.clone();
                let expected = domain.thread_id();
                let (send, receive) = oneshot::channel();
                context
                    .execute(domain.dispatcher(), move |_| {
                        Box::pin(async move {
                            assert_eq!(std::thread::current().id(), expected);
                            let object = worker_caller
                                .require_object(super::super::INTERFACE)
                                .await?;
                            let public = CoordinatorServiceClient::new(
                                object,
                                worker_caller,
                            )?;
                            let snapshot = public.snapshot().await?;
                            let _ = send.send(snapshot);
                            Ok(Effect::read(Wire::Null))
                        })
                    })
                    .await
                    .unwrap();
                assert_eq!(receive.await.unwrap().unwrap().sequence, 9182);
                scope.close().await.unwrap();
                replacement.retire().await.unwrap();
                app.shutdown().await.unwrap();
            })
            .await;
    }
}
