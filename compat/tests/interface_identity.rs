//! 固定方法结构绑定运行时身份；owner、调用者上下文与客户端指纹都走真实内核路径
use composition_compat::*;
use composition_core::{Runtime, View};
use std::{collections::BTreeMap, rc::Rc};

struct NamedService;
#[component_interface(namespace = "test", name = "template", version = 1)]
impl NamedService {
    #[component_method(name = "provider-load")]
    pub async fn provider_load(&self, value: String) -> Result<String> {
        Ok(value)
    }
    pub fn exact(&self, value: u64) -> Result<u64> {
        Ok(value)
    }
    pub fn caller(&self, context: GuestContext) -> Result<u64> {
        Ok(context.identity().epoch)
    }
    pub fn caller_identity(&self, context: GuestContext) -> Result<String> {
        Ok(format!("{:?}", context.identity()))
    }
    pub fn passthrough(&self, value: Value) -> Result<Value> {
        Ok(value)
    }
}
fn identity() -> InterfaceId {
    InterfaceId {
        namespace: "test".into(),
        name: "late_service".into(),
        major: 7,
    }
}
#[test]
fn fixed_fingerprint_is_shared_without_replacing_dynamic_identity() {
    let first = NamedService::contract_fingerprint().unwrap();
    let second = NamedService::contract_fingerprint().unwrap();
    assert!(matches!(first, std::borrow::Cow::Borrowed(_)));
    assert_eq!(first.as_ptr(), second.as_ptr());
    assert_eq!(first, NamedService::contract().fingerprint().unwrap());
    assert_ne!(
        first,
        NamedService::contract_at(identity()).fingerprint().unwrap()
    );
}
#[test]
fn renamed_method_and_dynamic_identity_preserve_independent_manual_contract() {
    let contract = Contract {
        interface: identity(),
        types: BTreeMap::new(),
        methods: BTreeMap::from([
            (
                "caller_identity".into(),
                Method {
                    arguments: vec![],
                    output: Shape::String,
                },
            ),
            (
                "provider-load".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::String,
                },
            ),
            (
                "exact".into(),
                Method {
                    arguments: vec![Shape::Integer {
                        signed: false,
                        bits: 64,
                    }],
                    output: Shape::Integer {
                        signed: false,
                        bits: 64,
                    },
                },
            ),
            (
                "caller".into(),
                Method {
                    arguments: vec![],
                    output: Shape::Integer {
                        signed: false,
                        bits: 64,
                    },
                },
            ),
            (
                "passthrough".into(),
                Method {
                    arguments: vec![Shape::Dynamic],
                    output: Shape::Dynamic,
                },
            ),
        ]),
    };
    assert_eq!(NamedService::contract_at(identity()), contract);
    assert_eq!(
        NamedService::contract_at(identity()).fingerprint().unwrap(),
        contract.fingerprint().unwrap()
    );
}
#[tokio::test]
async fn generated_owned_export_uses_original_owner_and_runtime_identity() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let executor = LocalExecutor::new();
            let loader = Loader::new(executor.clone(), Interfaces::default());
            let runtime = Runtime::new_local();
            let saved = Rc::new(std::cell::RefCell::new(None));
            let slot = saved.clone();
            let local = executor.clone();
            let component = loader
                .native(
                    Definition {
                        name: "owner".into(),
                        backend: "native".into(),
                        source: String::new(),
                        inject: vec![],
                        provide: vec![],
                    },
                    move |context, _| {
                        let slot = slot.clone();
                        let executor = local.clone();
                        Box::pin(async move {
                            let object = Rc::new(NamedService).export_owned(
                                &executor,
                                context.core_owner(),
                                identity(),
                            )?;
                            *slot.borrow_mut() = Some((context, object));
                            Ok(Effect::read(Value::Null))
                        })
                    },
                )
                .unwrap();
            let owner =
                runtime.insert(component, View::default()).await.unwrap();
            runtime.settle().await.unwrap();
            let (context, object) = saved.borrow_mut().take().unwrap();
            let portable = portable::ServiceObject::from(object.clone());
            assert!(
                std::ptr::eq(portable.contract(), object.contract()),
                "本地中立能力必须共享已冻结描述，不能再复制完整类型图"
            );
            drop(portable);
            assert!(
                NamedServiceClient::new(object.clone(), context.clone())
                    .is_err()
            );
            let client = NamedServiceClient::new_at(
                object.clone(),
                context.clone(),
                identity(),
            )
            .unwrap();
            assert_eq!(
                client.provider_load("原始参数".into()).await.unwrap(),
                "原始参数"
            );
            assert_eq!(client.exact(u64::MAX).await.unwrap(), u64::MAX);
            assert_eq!(
                client.caller().await.unwrap(),
                context.identity().epoch
            );
            let caller_slot = Rc::new(std::cell::RefCell::new(None));
            let destination = caller_slot.clone();
            let consumer = loader
                .native(
                    Definition {
                        name: "different-caller".into(),
                        backend: "native".into(),
                        source: String::new(),
                        inject: vec![],
                        provide: vec![],
                    },
                    move |caller, _| {
                        let destination = destination.clone();
                        Box::pin(async move {
                            *destination.borrow_mut() = Some(caller);
                            Ok(Effect::read(Value::Null))
                        })
                    },
                )
                .unwrap();
            runtime.insert(consumer, View::default()).await.unwrap();
            runtime.settle().await.unwrap();
            let caller = caller_slot.borrow_mut().take().unwrap();
            assert_ne!(caller.identity(), context.identity());
            let rebound = client.in_context(caller.clone());
            assert_eq!(
                rebound.provider_load("same target".into()).await.unwrap(),
                "same target"
            );
            assert_eq!(
                rebound.caller_identity().await.unwrap(),
                format!("{:?}", caller.identity())
            );
            assert_eq!(
                client.caller_identity().await.unwrap(),
                format!("{:?}", context.identity())
            );
            drop(rebound);
            drop(caller);
            assert!(matches!(
                client.passthrough(Value::Unsigned(u64::MAX)).await.unwrap(),
                Value::Unsigned(u64::MAX)
            ));
            runtime.request_dispose(owner).unwrap();
            runtime.settle().await.unwrap();
            assert!(client.exact(1).await.is_err());
            drop(client);
            drop(object);
            drop(context);
            runtime.shutdown().await.unwrap();
            executor.close().await.unwrap();
        })
        .await;
}
