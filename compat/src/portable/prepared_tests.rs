use super::*;
use crate::portable::{
    CallBackend, CallContext, CallEffect, CallHandler, Callback,
    CallbackHandler, ServiceObject,
};
use crate::{
    ComponentValue, Contract, Definition, Effect, Error, ExportObject,
    GuestContext, Interfaces, Loader, LocalExecutor, LocalFuture, Object,
    PortableValue, Shape, Value, component_interface,
};
use composition_core::{Runtime, View};
use std::{cell::Cell, cell::RefCell, rc::Rc};

thread_local! {
    static CONTRACTS: Cell<usize> = const { Cell::new(0) };
    static DESCRIPTORS: Cell<usize> = const { Cell::new(0) };
}

struct Echo;
#[derive(ComponentValue, PortableValue)]
struct Payload {
    text: String,
}
#[component_interface(
    namespace = "test",
    name = "prepared_export",
    version = 1,
    portable
)]
impl Echo {
    pub fn echo(&self, value: String) -> Result<String> {
        Ok(value)
    }
    pub fn dto(&self, value: Payload) -> Result<Payload> {
        Ok(value)
    }
}

// 手写导出避免宏实现的缓存影响计数；此类型刻意没有 Clone。
struct Counted;
type DispatchFuture<'a, T> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<T>> + 'a>>;
impl ExportObject for Counted {
    fn contract() -> Contract {
        CONTRACTS.with(|count| count.set(count.get() + 1));
        Echo::contract()
    }
    fn contract_descriptor() -> Result<ContractDescriptor> {
        DESCRIPTORS.with(|count| count.set(count.get() + 1));
        ContractDescriptor::new(Self::contract())
    }
    fn portable_contract() -> Contract {
        Self::contract()
    }
    fn dispatch_portable(
        &self,
        method: String,
        args: Vec<Value>,
    ) -> DispatchFuture<'_, Value> {
        Box::pin(async move { Echo.dispatch_portable(method, args).await })
    }
    fn dispatch(
        &self,
        context: GuestContext,
        method: String,
        args: Vec<Value>,
    ) -> DispatchFuture<'_, Effect> {
        Box::pin(async move { Echo.dispatch(context, method, args).await })
    }
    fn export(
        self: Rc<Self>,
        executor: &LocalExecutor,
        owner: GuestContext,
    ) -> Result<Object> {
        Rc::new(Echo).export(executor, owner)
    }
}
impl PortableExport for Counted {
    fn dispatch_shared(
        self: Rc<Self>,
        context: CallContext,
        method: String,
        args: Vec<Value>,
    ) -> LocalFuture<Result<CallEffect<Value>>> {
        Rc::new(Echo).dispatch_shared(context, method, args)
    }
}

fn counts() -> (usize, usize) {
    (CONTRACTS.with(Cell::get), DESCRIPTORS.with(Cell::get))
}

// 仅实现旧 publish 接口，覆盖外部后端的默认兼容路径。
struct LegacyBackend(CallContext, Rc<Cell<usize>>);
impl CallBackend for LegacyBackend {
    fn invoke(
        &self,
        capability: Value,
        method: String,
        arguments: Vec<Value>,
    ) -> LocalFuture<Result<Value>> {
        let context = self.0.clone();
        Box::pin(
            async move { context.invoke(capability, &method, arguments).await },
        )
    }
    fn publish(
        &self,
        contract: Contract,
        handler: CallHandler,
    ) -> Result<ServiceObject> {
        self.1.set(self.1.get() + 1);
        self.0.publish_handler(contract, handler)
    }
    fn callback(&self, handler: CallbackHandler) -> Result<Callback> {
        self.0.callback(handler)
    }
    fn sleep(&self, milliseconds: u64) -> LocalFuture<Result<()>> {
        let context = self.0.clone();
        Box::pin(async move { context.sleep(milliseconds).await })
    }
}

#[test]
fn prepared_token_is_send_and_clone_preserves_owned_description() {
    fn assert_send<T: Send>() {}
    assert_send::<PreparedExport<Counted>>();
    let prepared = PreparedExport::<Counted>::new().unwrap();
    let cloned = prepared.clone();
    assert!(std::ptr::eq(
        prepared.descriptor().contract(),
        cloned.descriptor().contract(),
    ));
    let owner = Rc::new(prepared);
    let weak = Rc::downgrade(&owner);
    drop(owner);
    assert!(weak.upgrade().is_none());
    assert!(cloned.descriptor().contract().methods.contains_key("echo"));
}

async fn owner(
    runtime: &Runtime,
    executor: &LocalExecutor,
    name: &str,
) -> (composition_core::FiberId, GuestContext) {
    let saved = Rc::new(RefCell::new(None));
    let slot = saved.clone();
    let component = Loader::new(executor.clone(), Interfaces::default())
        .native(
            Definition {
                name: name.into(),
                backend: "native".into(),
                source: String::new(),
                inject: vec![],
                provide: vec![],
            },
            move |context, _| {
                *slot.borrow_mut() = Some(context);
                Box::pin(async { Ok(Effect::read(Value::Null)) })
            },
        )
        .unwrap();
    let id = runtime.insert(component, View::default()).await.unwrap();
    runtime.settle().await.unwrap();
    let context = saved.borrow_mut().take().unwrap();
    (id, context)
}

async fn echo(object: &ServiceObject, caller: &CallContext) -> Result<String> {
    let value = object
        .invoke(caller, "echo", vec![Value::String("ok".into())])
        .await?;
    String::from_value(value)
}

#[tokio::test]
async fn prepared_publications_share_only_description_and_keep_owner_checks() {
    tokio::task::LocalSet::new()
        .run_until(async {
            CONTRACTS.with(|count| count.set(0));
            DESCRIPTORS.with(|count| count.set(0));
            let executor = LocalExecutor::new();
            let runtime = Runtime::new_local();
            let (first_id, first) = owner(&runtime, &executor, "first").await;
            let (_, second) = owner(&runtime, &executor, "second").await;
            let (_, caller) = owner(&runtime, &executor, "caller").await;
            let first =
                CallContext::local(caller.clone(), first, executor.clone());
            let second =
                CallContext::local(caller.clone(), second, executor.clone());
            let caller = CallContext::caller(caller);
            let prepared = PreparedExport::<Counted>::new().unwrap();
            let cloned = prepared.clone();
            assert_eq!(counts(), (1, 1));
            let mut objects = Vec::new();
            for _ in 0..8 {
                let object =
                    first.publish_prepared(Rc::new(Counted), &cloned).unwrap();
                let Value::Object(local) = object.clone().into_value() else {
                    panic!("local object required")
                };
                // 同一不可变描述实例证明本地发布没有重新校验或计算指纹。
                assert!(std::ptr::eq(
                    local.descriptor().contract(),
                    prepared.descriptor.contract(),
                ));
                assert_eq!(echo(&object, &caller).await.unwrap(), "ok");
                objects.push(local);
            }
            assert_eq!(counts(), (1, 1));
            for (index, object) in objects.iter().enumerate() {
                for other in &objects[..index] {
                    assert_ne!(object.identity(), other.identity());
                }
            }
            let other = second
                .publish_prepared(Rc::new(Counted), &prepared)
                .unwrap();
            assert!(matches!(
                caller.publish_prepared(Rc::new(Counted), &prepared),
                Err(Error::InvalidOperation(_))
            ));
            runtime.retire(first_id).await.unwrap();
            runtime.settle().await.unwrap();
            for object in objects {
                assert!(matches!(
                    echo(&ServiceObject::from(object), &caller).await,
                    Err(Error::Core(composition_core::Error::StaleActivation))
                ));
            }
            assert_eq!(echo(&other, &caller).await.unwrap(), "ok");
            drop((prepared, cloned));
            let prepared = PreparedExport::<Counted>::new().unwrap();
            assert_eq!(
                counts(),
                (2, 2),
                "owner token release leaves no global cache"
            );
            drop(prepared);
            runtime.shutdown().await.unwrap();
            assert!(echo(&other, &caller).await.is_err());
            executor.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn dynamic_publication_rejects_same_identity_with_changed_shape() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let executor = LocalExecutor::new();
            let runtime = Runtime::new_local();
            let (_, guest) = owner(&runtime, &executor, "dynamic").await;
            let context =
                CallContext::local(guest.clone(), guest, executor.clone());
            let calls = Rc::new(Cell::new(0));
            let legacy =
                CallContext::new(LegacyBackend(context.clone(), calls.clone()));
            let prepared = PreparedExport::<Echo>::new().unwrap();
            let object =
                legacy.publish_prepared(Rc::new(Echo), &prepared).unwrap();
            assert_eq!(echo(&object, &legacy).await.unwrap(), "ok");
            let handler = Rc::new(|_, _, _| {
                Box::pin(async {
                    Ok(CallEffect::read(Value::String("ok".into())))
                }) as LocalFuture<Result<CallEffect<Value>>>
            });
            let object = legacy
                .publish_handler_descriptor(prepared.descriptor(), handler)
                .unwrap();
            assert_eq!(echo(&object, &legacy).await.unwrap(), "ok");
            assert_eq!(calls.get(), 2);
            let mut changed = Echo::contract();
            changed.methods.get_mut("echo").unwrap().output = Shape::Null;
            assert!(matches!(
                context.publish_at(Rc::new(Echo), changed),
                Err(Error::ContractMismatch(_))
            ));
            let mut changed = Echo::contract();
            *changed.types.values_mut().next().unwrap() = Shape::Null;
            assert!(matches!(
                context.publish_at(Rc::new(Echo), changed),
                Err(Error::ContractMismatch(_))
            ));
            let mut dynamic = Echo::interface_id();
            dynamic.name = "renamed".into();
            let object = context
                .publish_at(Rc::new(Echo), Echo::contract_at(dynamic))
                .unwrap();
            assert_eq!(echo(&object, &context).await.unwrap(), "ok");
            runtime.shutdown().await.unwrap();
            executor.close().await.unwrap();
        })
        .await;
}
