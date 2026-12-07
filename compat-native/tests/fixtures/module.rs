use composition_compat::{Contract, InterfaceId, Method, Shape, Value};
use composition_native::{
    Capability, Wire, native_interface,
    sdk::{Host, Module, NativeEffect, NativeFuture},
    typed::{Callback, EffectValue, NativeExport, NativeResult, PublishedObject},
};
use std::{cell::Cell, collections::BTreeMap, rc::Rc};

struct Service {
    count: Rc<Cell<u64>>,
}

// 正常业务方法走真实宏生成的参数读取和分派。
#[native_interface(namespace = "late", name = "service", version = 1)]
impl Service {
    pub fn echo(&self, value: Value) -> NativeResult<Value> {
        Ok(value)
    }

    pub fn binary(&self, value: Value) -> NativeResult<Value> {
        Ok(value)
    }

    pub fn make(&self, host: Host, label: String) -> NativeResult<PublishedObject> {
        host.publish(Rc::new(Child { label }))
    }

    pub fn count(&self) -> NativeResult<u64> {
        Ok(self.count.get())
    }

    pub fn acquire(&self) -> NativeResult<EffectValue<u64>> {
        let effect = acquire(self.count.clone());
        Ok(EffectValue {
            value: effect.value.and_then(|value| {
                let Wire::Unsigned(value) = value else {
                    return Err("unsigned required".into());
                };
                Ok(value)
            }),
            undo: effect.undo,
        })
    }

    pub async fn callback(
        &self,
        host: Host,
        callback: Callback,
        text: String,
    ) -> NativeResult<String> {
        callback.call(&host, text).await
    }

    pub async fn deferred(&self) -> NativeResult<String> {
        let effect = deferred().await;
        let Wire::String(value) = effect.value? else {
            return Err("string required".into());
        };
        Ok(value)
    }
}

struct Child {
    label: String,
}

#[native_interface(namespace = "late", name = "child", version = 1)]
impl Child {
    pub fn get(&self) -> NativeResult<String> {
        Ok(self.label.clone())
    }
}

fn method(arguments: Vec<Shape>, output: Shape) -> Method {
    Method { arguments, output }
}

fn service_id() -> InterfaceId {
    InterfaceId {
        namespace: "late".into(),
        name: "service".into(),
        major: 1,
    }
}

fn child_contract() -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "late".into(),
            name: "child".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([("get".into(), method(vec![], Shape::String))]),
    }
}

fn contract() -> Contract {
    let unsigned = Shape::Integer {
        signed: false,
        bits: 64,
    };
    Contract {
        interface: service_id(),
        types: BTreeMap::from([(
            "LateRequest".into(),
            Shape::Record(BTreeMap::from([
                ("text".into(), Shape::String),
                ("number".into(), unsigned.clone()),
            ])),
        )]),
        methods: BTreeMap::from([
            (
                "echo".into(),
                method(
                    vec![Shape::Ref("LateRequest".into())],
                    Shape::Ref("LateRequest".into()),
                ),
            ),
            (
                "binary".into(),
                method(vec![Shape::Dynamic], Shape::Dynamic),
            ),
            ("forged_host".into(), method(vec![], Shape::Dynamic)),
            ("changed_root".into(), method(vec![], Shape::Dynamic)),
            (
                "callback".into(),
                method(vec![Shape::Callable, Shape::String], Shape::String),
            ),
            ("acquire".into(), method(vec![], unsigned.clone())),
            ("count".into(), method(vec![], unsigned)),
            ("bad_output".into(), method(vec![], Shape::String)),
            ("deferred".into(), method(vec![], Shape::String)),
            ("cleanup_fail".into(), method(vec![], Shape::Null)),
            (
                "make".into(),
                method(
                    vec![Shape::String],
                    Shape::Object(child_contract().interface),
                ),
            ),
            ("root".into(), method(vec![], Shape::Object(service_id()))),
        ]),
    }
}

fn acquire(count: Rc<Cell<u64>>) -> NativeEffect {
    count.set(count.get() + 1);
    NativeEffect {
        value: Ok(Wire::Unsigned(count.get())),
        undo: Some(Box::new(move |_| {
            Box::pin(async move {
                count.set(count.get() - 1);
                Ok(Wire::Null)
            })
        })),
    }
}

async fn deferred() -> NativeEffect {
    let mut polls = 0;
    std::future::poll_fn(move |_| {
        polls += 1;
        if polls < 3 {
            std::task::Poll::Pending
        } else {
            std::task::Poll::Ready(())
        }
    })
    .await;
    NativeEffect::read(Wire::String("async-complete".into()))
}

fn execute(
    host: Host,
    service: Rc<Service>,
    method: String,
    args: Vec<Wire>,
) -> NativeFuture<NativeEffect> {
    Box::pin(async move {
        match method.as_str() {
            // 以下分支故意在 Wire 边界伪造能力或错误输出，不能让类型宏
            // 提前拒绝而丢失宿主侧契约/回执验证的故障注入意义。
            "forged_host" => Ok(NativeEffect::read(Wire::Host(Capability {
                id: u64::MAX,
                contract: None,
            }))),
            "changed_root" => Ok(NativeEffect::read(Wire::Guest(Capability {
                id: 0,
                contract: Some(child_contract()),
            }))),
            "bad_output" => Ok(acquire(service.count.clone())),
            "cleanup_fail" => Ok(NativeEffect {
                value: Ok(Wire::Null),
                undo: Some(Box::new(|_| {
                    Box::pin(async { Err("清理失败，必须保留代码".into()) })
                })),
            }),
            // target=0 自引用是根对象身份测试，不能改成 publish 新对象。
            "root" => Ok(NativeEffect::read(Wire::Guest(Capability {
                id: 0,
                contract: Some(contract()),
            }))),
            _ => service.native_dispatch(host, method, args).await,
        }
    })
}

fn module() -> Module {
    let service = Rc::new(Service {
        count: Rc::new(Cell::new(0)),
    });
    Module::new(contract(), move |host, method, args| {
        execute(host, service.clone(), method, args)
    })
}
composition_native::export_module!(module);
