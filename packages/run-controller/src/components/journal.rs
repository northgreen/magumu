//! 文件与独占锁属于稳定存储权威；agent.journal是可替换的检查点策略门面
use crate::checkpoint::{Timing, timing_enabled};
use crate::*;
mod read;
pub(super) use read::execute as execute_read;
#[cfg(test)]
#[path = "journal_interruption_tests/mod.rs"]
mod interruption_fault_tests;
#[cfg(test)]
#[path = "task_fault_tests/mod.rs"]
mod task_fault_tests;
use composition_compat::{
    ComponentValue, Contract, ExportObject, GuestContext, component_interface,
};
use std::sync::{Arc, Mutex};
use std::{cell::RefCell, rc::Rc};
/// 可替换检查点策略接口；稳定文件与锁权威另属 journal_storage
pub const INTERFACE: &str = "agent.journal/v2";
pub(crate) const STORAGE: &str = "agent.journal_storage/v2";
/// 返回策略的类型化 append 契约，不把业务快照编码为组件 JSON 文本
pub fn contract() -> Contract {
    JournalService::contract()
}
fn storage_contract() -> Contract {
    JournalService::contract_at(storage_identity())
}
pub(crate) fn storage_identity() -> composition_compat::InterfaceId {
    composition_compat::InterfaceId {
        namespace: "agent".into(),
        name: "journal_storage".into(),
        major: 2,
    }
}
/// 迁移只转交连续性能力：文件、独占锁和最后成功序号仍由原owner持有
#[derive(Clone, ComponentValue)]
#[component_value(name = "agent.journal_state", version = 1)]
struct JournalState {
    version: String,
    sequence: u64,
}
pub(super) struct Storage {
    pub(super) journal: Journal,
    sequence: u64,
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("Journal组件调用失败：{error}"))
}
#[derive(composition_host::Component)]
#[component(
    contracts = vec![
        storage_contract(),
        magumu_session_api::components::history::contract(),
        magumu_session_api::components::entities::contract(),
    ],
    initialize = initialize_storage,
    exports = export_storage
)]
struct JournalService {
    #[input]
    journal: Arc<Mutex<Storage>>,
    #[input]
    owner_slot: Rc<RefCell<Option<GuestContext>>>,
}
#[component_interface(namespace = "agent", name = "journal", version = 2)]
impl JournalService {
    pub async fn append(
        &self,
        snapshot: Snapshot,
    ) -> composition_compat::Result<Result<()>> {
        let journal = self.journal.clone();
        let dispatch = timing_enabled()
            .then(|| tracing::dispatcher::get_default(Clone::clone));
        let result = tokio::task::spawn_blocking(move || {
            let append = || {
                let timing = Timing::new(snapshot.sequence, "lock_wait");
                let result = journal
                    .lock()
                    .map_err(|_| Error::Io("Journal写入锁损坏".into()));
                if let Some(timing) = timing {
                    timing.finish("returned", result.as_ref().err());
                }
                let mut storage = result?;
                let timing = Timing::new(snapshot.sequence, "storage_append");
                let result = storage.journal.append(&snapshot);
                if let Some(timing) = timing {
                    timing.finish("returned", result.as_ref().err());
                }
                result?;
                storage.sequence = snapshot.sequence;
                Ok(())
            };
            match dispatch {
                Some(dispatch) => {
                    tracing::dispatcher::with_default(&dispatch, append)
                }
                None => append(),
            }
        })
        .await
        .map_err(|error| Error::Io(error.to_string()))
        .and_then(|result| result);
        Ok(result)
    }
}
async fn initialize_storage(
    instance: JournalService,
    owner: GuestContext,
    _: composition_compat::LocalExecutor,
) -> composition_compat::Result<JournalService> {
    *instance.owner_slot.borrow_mut() = Some(owner);
    Ok(instance)
}
fn export_storage(
    instance: Rc<JournalService>,
    owner: GuestContext,
    executor: composition_compat::LocalExecutor,
) -> composition_compat::Result<Vec<composition_compat::Object>> {
    let history = super::history::export(
        instance.journal.clone(),
        owner.clone(),
        &executor,
    )?;
    let entities = super::entities::export(
        instance.journal.clone(),
        owner.clone(),
        &executor,
    )?;
    Ok(vec![
        instance.export_owned(
            &executor,
            owner.core_owner(),
            storage_contract().interface,
        )?,
        history,
        entities,
    ])
}
pub(crate) async fn install(
    application: &Application,
    journal: Journal,
) -> Result<JournalClient> {
    let previous = application.interfaces().describe(INTERFACE).ok();
    if let Some(previous) = &previous
        && previous.fingerprint().map_err(bridge)?
            != contract().fingerprint().map_err(bridge)?
    {
        return Err(Error::Configuration("Journal契约不匹配".into()));
    }
    let journal = Arc::new(Mutex::new(Storage {
        journal,
        sequence: 0,
    }));
    let owner_slot = Rc::new(RefCell::new(None));
    application
        .install::<JournalService>(JournalServiceInputs {
            journal: journal.clone(),
            owner_slot: owner_slot.clone(),
        })
        .await
        .map_err(bridge)?;
    let owner = owner_slot.borrow_mut().take().ok_or(Error::Interrupted)?;
    if previous.is_none() {
        let source = Rc::new(JournalService {
            journal: journal.clone(),
            owner_slot,
        })
        .export(&application.executor(), owner.clone())
        .map_err(bridge)?;
        let authority = composition_host::authority::Authority::new(
            vec![source],
            move |_| {
                let journal = journal.clone();
                Box::pin(async move {
                    // drain已等完append；这里只读取元数据，不在本地执行文件IO
                    let sequence = journal
                        .lock()
                        .map_err(|_| {
                            composition_compat::Error::InvalidOperation(
                                "Journal写入锁损坏".into(),
                            )
                        })?
                        .sequence;
                    JournalState {
                        version: "journal-v2026".into(),
                        sequence,
                    }
                    .into_value()
                })
            },
        )
        .map_err(bridge)?;
        authority
            .install_facade(
                application,
                &owner,
                "journal",
                vec![STORAGE.into()],
            )
            .await
            .map_err(bridge)?;
    }
    Ok(JournalClient {
        application: application.clone(),
        context: tokio::sync::watch::channel(None).0,
    })
}
#[derive(Clone)]
pub(crate) struct JournalClient {
    application: Application,
    context:
        tokio::sync::watch::Sender<Option<composition_compat::GuestContext>>,
}
impl JournalClient {
    pub fn bind(&self, context: composition_compat::GuestContext) {
        self.context.send_replace(Some(context));
    }
    pub fn is_cleanup(&self) -> bool {
        self.context
            .borrow()
            .as_ref()
            .is_some_and(|context| context.is_cleanup())
    }
    #[cfg(test)]
    pub async fn append(&self, snapshot: &Snapshot) -> Result<()> {
        let timing = Timing::new(snapshot.sequence, "snapshot_clone");
        let snapshot = snapshot.clone();
        if let Some(timing) = timing {
            timing.finish("returned", None);
        }
        self.append_owned(snapshot).await
    }
    pub(crate) async fn append_owned(&self, snapshot: Snapshot) -> Result<()> {
        let sequence = snapshot.sequence;
        if self.is_cleanup() {
            return self.append_cleanup(snapshot).await;
        }
        let cancellation = self.application.cancellation();
        let timing = Timing::new(snapshot.sequence, "prepare_scope");
        // 取消必须覆盖整个发现/建Scope阶段，不能只在第一个await之前检查。
        // 此阶段尚未调用策略，可以安全地把同一检查点交给清理上下文。
        let prepared = tokio::select! {
            biased;
            _ = cancellation.cancelled() => None,
            result = self.prepare_append() => Some(result),
        };
        if let Some(timing) = timing {
            let error =
                prepared.as_ref().and_then(|result| result.as_ref().err());
            let outcome = if cancellation.is_cancelled() || prepared.is_none() {
                "cancelled"
            } else {
                "returned"
            };
            timing.finish(outcome, error);
        }
        let prepared = match prepared {
            Some(Ok(prepared)) if !cancellation.is_cancelled() => prepared,
            Some(Err(error)) if !cancellation.is_cancelled() => {
                return Err(error);
            }
            other => {
                if let Some(Ok((_, _, scope))) = other {
                    let timing = Timing::new(snapshot.sequence, "scope_close");
                    let result = scope.close().await.map_err(bridge);
                    if let Some(timing) = timing {
                        timing.finish("returned", result.as_ref().err());
                    }
                    result?;
                }
                return self.append_cleanup(snapshot).await;
            }
        };
        let (object, lease, scope) = prepared;
        let client = JournalServiceClient::new(object, scope.context())
            .map_err(bridge)?;
        // 从这里起append已提交给core；即使根取消也必须排空原调用，禁止重放。
        let timing = Timing::new(sequence, "component_call");
        let result = client.append(snapshot).await.map_err(bridge);
        if let Some(timing) = timing {
            let error = match &result {
                Ok(result) => result.as_ref().err(),
                Err(error) => Some(error),
            };
            timing.finish("returned", error);
        }
        let timing = Timing::new(sequence, "scope_close");
        let cleanup = scope.close().await.map_err(bridge);
        if let Some(timing) = timing {
            timing.finish("returned", cleanup.as_ref().err());
        }
        drop(client);
        drop(lease);
        result?.and(cleanup)
    }
    async fn append_cleanup(&self, snapshot: Snapshot) -> Result<()> {
        let mut changes = self.context.subscribe();
        while !self.is_cleanup() {
            changes.changed().await.map_err(|_| Error::Interrupted)?;
        }
        let context =
            self.context.borrow().clone().ok_or(Error::Interrupted)?;
        // 根退役时门面可能已撤下；Actor仍持有稳定存储依赖和清理权限。
        append_owned_in(&context, STORAGE, snapshot).await
    }
    async fn prepare_append(
        &self,
    ) -> Result<(
        composition_compat::Object,
        composition_core::CallLease,
        composition_host::Scope,
    )> {
        // 发现Scope只用于取得本次策略及代码租约，不让cutover使写入caller失效。
        // 已选择的策略可以排空；不能重放可能已经产生副作用的append。
        let binding =
            self.application.provider(INTERFACE).await.map_err(bridge)?;
        let selected = select_policy(&self.application).await;
        let (object, lease) = match selected {
            Err(_)
                if !self.application.cancellation().is_cancelled()
                    && self
                        .application
                        .provider(INTERFACE)
                        .await
                        .map_err(bridge)?
                        != binding =>
            {
                // 只在发现确实换代时重取一次能力；此时从未调用append。
                select_policy(&self.application).await.map_err(bridge)?
            }
            result => result.map_err(bridge)?,
        };
        let scope = self
            .application
            .scope("journal.append", vec![])
            .await
            .map_err(bridge)?;
        Ok((object, lease, scope))
    }
}
async fn select_policy(
    application: &Application,
) -> composition_compat::Result<(
    composition_compat::Object,
    composition_core::CallLease,
)> {
    let discovery = application
        .scope("journal.checkpoint", vec![INTERFACE.into()])
        .await?;
    let selected: composition_compat::Result<_> = async {
        let object = discovery.context().require_object(INTERFACE).await?;
        let lease = object.pin_owner().await?;
        Ok((object, lease))
    }
    .await;
    let cleanup = discovery.close().await;
    let selected = selected?;
    cleanup?;
    Ok(selected)
}
#[cfg(test)]
async fn append_in(
    context: &GuestContext,
    interface: &str,
    snapshot: &Snapshot,
) -> Result<()> {
    append_owned_in(context, interface, snapshot.clone()).await
}
async fn append_owned_in(
    context: &GuestContext,
    interface: &str,
    snapshot: Snapshot,
) -> Result<()> {
    let object = context.require_object(interface).await.map_err(bridge)?;
    let identity = if interface == STORAGE {
        storage_identity()
    } else {
        contract().interface
    };
    let client =
        JournalServiceClient::new_at(object, context.clone(), identity)
            .map_err(bridge)?;
    client.append(snapshot).await.map_err(bridge)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[tokio::test]
    async fn cancellation_after_dispatch_preserves_closed_and_business_errors_without_replay()
     {
        tokio::task::LocalSet::new()
            .run_until(async {
                for closed in [true, false] {
                    // 准备：策略确认已进入append后才允许取消。
                    let application = Application::new();
                    application.start().await.unwrap();
                    let entered = Rc::new(tokio::sync::Notify::new());
                    let release = tokio_util::sync::CancellationToken::new();
                    let calls = Rc::new(std::cell::Cell::new(0));
                    let observed = (entered.clone(), release.clone(), calls.clone());
                    application
                        .provide(contract(), move |owner, executor| {
                            let (entered, release, calls) = observed.clone();
                            Box::pin(async move {
                                composition_compat::Object::export(
                                    &executor,
                                    owner,
                                    contract(),
                                    move |_, _, _| {
                                        let (entered, release, calls) =
                                            (entered.clone(), release.clone(), calls.clone());
                                        Box::pin(async move {
                                            calls.set(calls.get() + 1);
                                            entered.notify_one();
                                            release.cancelled().await;
                                            if closed {
                                                return Err(composition_compat::Error::Closed);
                                            }
                                            Ok(composition_compat::Effect::read(
                                                Err::<(), Error>(Error::Io("write failed".into()))
                                                    .into_value()?,
                                            ))
                                        })
                                    },
                                )
                            })
                        })
                        .await
                        .unwrap();
                    let directory = tempfile::tempdir().unwrap();
                    let path = directory.path().join("not-replayed.jsonl");
                    let (storage, snapshot) = Journal::open(&path).unwrap();
                    let generation =
                        Journal::durable_generation(&path).unwrap();
                    let journal = install(&application, storage).await.unwrap();
                    let append =
                        tokio::task::spawn_local(async move { journal.append(&snapshot).await });

                    // 触发：根取消不允许丢弃已调用策略的结果，更不能改走storage。
                    tokio::time::timeout(std::time::Duration::from_secs(3), entered.notified())
                        .await
                        .unwrap();
                    application.request_shutdown();
                    release.cancel();
                    let result = tokio::time::timeout(std::time::Duration::from_secs(3), append)
                        .await
                        .unwrap()
                        .unwrap();
                    if closed {
                        assert_eq!(
                            result,
                            Err(bridge(composition_compat::Error::Core(
                                composition_core::Error::ActivationFailed("Closed".into()),
                            ))),
                        );
                    } else {
                        assert_eq!(result, Err(Error::Io("write failed".into())));
                    }
                    assert_eq!(calls.get(), 1);
                    assert_eq!(
                        Journal::durable_generation(&path).unwrap(),
                        generation,
                    );
                    assert_eq!(Journal::read_latest(&path).unwrap().sequence, 0);

                    // 回收：失败没有留下在途调用或锁。
                    application.shutdown().await.unwrap();
                    assert_eq!(application.executor().live_endpoints(), 0);
                    drop(Journal::open(&path).unwrap());
                }
            })
            .await;
    }
    #[tokio::test]
    async fn cancellation_between_discovery_polls_hands_off_the_unsubmitted_write()
     {
        tokio::task::LocalSet::new()
            .run_until(async {
                // 准备：稳定storage依赖和清理回执，与Coordinator的关闭约束相同。
                let application = Application::new();
                application.start().await.unwrap();
                let directory = tempfile::tempdir().unwrap();
                let path = directory.path().join("checkpoint.jsonl");
                let (storage, mut snapshot) = Journal::open(&path).unwrap();
                snapshot.sequence = 1;
                let generation = Journal::durable_generation(&path).unwrap();
                let journal = install(&application, storage).await.unwrap();
                let owner = application
                    .scope_root("checkpoint.owner", vec![STORAGE.into()])
                    .await
                    .unwrap();
                journal.bind(owner.context());
                let (written, result) = tokio::sync::oneshot::channel::<Result<()>>();
                let result = Rc::new(RefCell::new(Some(result)));
                let cleanup_journal = journal.clone();
                let endpoint = application
                    .executor()
                    .endpoint(move |_, _| {
                        let result = result.borrow_mut().take().unwrap();
                        let journal = cleanup_journal.clone();
                        Box::pin(async move {
                            Ok(composition_compat::Effect::new(
                                composition_compat::Value::Null,
                                Box::new(move |context| {
                                    Box::pin(async move {
                                        journal.bind(context);
                                        result
                                            .await
                                            .map_err(|_| composition_compat::Error::Closed)?
                                            .map_err(|error| {
                                                composition_compat::Error::Script(error.to_string())
                                            })
                                    })
                                }),
                            ))
                        })
                    })
                    .unwrap();
                owner
                    .context()
                    .invoke(endpoint, composition_compat::Value::Null)
                    .await
                    .unwrap();

                // 触发：精确停在首次策略发现的await之后，再取消根。
                let mut append = std::pin::pin!(journal.append_owned(snapshot));
                std::future::poll_fn(|cx| {
                    assert!(std::future::Future::poll(append.as_mut(), cx).is_pending());
                    std::task::Poll::Ready(())
                })
                .await;
                application.request_shutdown();
                let flush = async {
                    let _ = written.send(append.await);
                };
                let close = async {
                    application.shutdown().await.unwrap();
                };
                tokio::time::timeout(std::time::Duration::from_secs(3), async {
                    tokio::join!(flush, close);
                })
                .await
                .unwrap();

                // 断言：真实提交仅增加一次持久代次，保留原序号。
                drop(owner);
                assert_eq!(
                    Journal::durable_generation(&path).unwrap(),
                    generation + 1,
                );
                assert_eq!(Journal::read_latest(&path).unwrap().sequence, 1);
                assert_eq!(application.executor().live_endpoints(), 0);
                let (journal, recovered) = Journal::open(&path).unwrap();
                assert_eq!(recovered.sequence, 1);
                drop(journal);
            })
            .await;
    }
    #[test]
    fn generated_journal_rejects_previous_wire_contract() {
        let previous = Contract {
            interface: InterfaceId {
                namespace: "agent".into(),
                name: "journal".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "append".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::String,
                },
            )]),
        };
        assert_ne!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
