//! 语言无关的模型服务与客户端，不把原生Model引用暴露给消费者
//!
//! generate用受管观察者传输事件/取消，JSON保留业务错误类型。
//! 调用完成后显式撤销发送权，不能等待脚本GC关闭通道，否则Worker会一直等待流结束
use crate::*;
use composition_compat::{Contract, Effect, InterfaceId, Method, Object, Shape, Value as Wire};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

/// 契约名称由稳定别名编码，避免用户模型名中的符号改变接口身份
pub fn interface(alias: &str) -> String {
    let encoded = alias
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    format!("agent.model_{encoded}/v1")
}
pub fn contract(alias: &str) -> Contract {
    let key = interface(alias);
    let name = key
        .strip_prefix("agent.")
        .unwrap()
        .strip_suffix("/v1")
        .unwrap();
    Contract {
        interface: InterfaceId {
            namespace: "agent".into(),
            name: name.into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([
            (
                "generate".into(),
                Method {
                    arguments: vec![Shape::String, Shape::Object(observer_id())],
                    output: Shape::String,
                },
            ),
            (
                "tokens".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::Integer {
                        signed: false,
                        bits: 64,
                    },
                },
            ),
        ]),
    }
}
pub(super) fn observer_id() -> InterfaceId {
    InterfaceId {
        namespace: "agent".into(),
        name: "model_observer".into(),
        major: 1,
    }
}
pub(crate) fn observer_contract() -> Contract {
    Contract {
        interface: observer_id(),
        types: BTreeMap::new(),
        methods: BTreeMap::from([
            (
                "push".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::Null,
                },
            ),
            (
                "cancelled".into(),
                Method {
                    arguments: vec![],
                    output: Shape::Null,
                },
            ),
        ]),
    }
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("组件调用失败：{error}"))
}
fn foreign(error: Error) -> composition_compat::Error {
    composition_compat::Error::Script(error.to_string())
}

/// 装配原生实现；返回的Models只包含组件客户端，不暴露实现Rc
pub async fn install(application: &Application, models: Models) -> Result<Models> {
    let mut clients = Models::new();
    for (alias, implementation) in models {
        let descriptor = contract(&alias);
        if let Ok(previous) = application.interfaces().describe(&interface(&alias)) {
            if previous.fingerprint().map_err(bridge)?
                != descriptor.fingerprint().map_err(bridge)?
            {
                return Err(Error::Configuration("模型组件契约不匹配".into()));
            }
            clients.insert(alias.clone(), client(application.clone(), &alias));
            continue;
        }
        let exported = descriptor.clone();
        application
            .provide(descriptor, move |owner, executor| {
                let implementation = implementation.clone();
                let descriptor = exported.clone();
                Box::pin(async move { export(&executor, owner, descriptor, implementation) })
            })
            .await
            .map_err(bridge)?;
        clients.insert(alias.clone(), client(application.clone(), &alias));
    }
    Ok(clients)
}
/// Adapter客户端与普通模型使用相同的观察流/取消桥，不复制一套事件执行器
pub(crate) fn export(
    executor: &composition_compat::LocalExecutor,
    owner: composition_compat::GuestContext,
    descriptor: Contract,
    implementation: Rc<dyn Model>,
) -> composition_compat::Result<Object> {
    Object::export(executor, owner, descriptor, move |context, method, args| {
        Box::pin(dispatch_model(
            implementation.clone(),
            context,
            method,
            args,
        ))
    })
}
async fn dispatch_model(
    implementation: Rc<dyn Model>,
    context: composition_compat::GuestContext,
    method: String,
    mut args: Vec<Wire>,
) -> composition_compat::Result<Effect> {
    let Wire::String(input) = args.remove(0) else {
        unreachable!("模型契约已校验String参数")
    };
    if method == "tokens" {
        return Ok(Effect::read(Wire::Unsigned(
            implementation.tokens(&input) as u64
        )));
    }
    let Wire::Object(observer) = args.remove(0) else {
        unreachable!("模型契约已校验观察者对象")
    };
    let request = serde_json::from_str(&input)
        .map_err(|error| composition_compat::Error::Script(error.to_string()))?;
    generate_observed(implementation, context, observer, request).await
}

/// 生成任务保留原调用上下文和日志span；取消只发信号，仍等待任务实际退出
async fn generate_observed(
    implementation: Rc<dyn Model>,
    context: composition_compat::GuestContext,
    observer: Object,
    request: ModelRequest,
) -> composition_compat::Result<Effect> {
    let cancel = CancellationToken::new();
    let (sender, mut events) = mpsc::channel(32);
    let task = tokio::task::spawn_local(
        composition_compat::in_context(
            context.clone(),
            implementation.generate(request, sender, cancel.clone()),
        )
        .in_current_span(),
    );
    let cancelled = observer.invoke(&context, "cancelled", vec![]);
    tokio::pin!(cancelled);
    let mut cancellation_seen = false;
    let mut forwarding_error = None;

    loop {
        tokio::select! {
            event = events.recv() => {
                let Some(event) = event else { break; };
                let encoded = serde_json::to_string(&event)
                    .map_err(|error| composition_compat::Error::Script(error.to_string()))?;
                let result = observer.invoke(&context, "push", vec![Wire::String(encoded)]).await;
                if let Err(error) = result {
                    forwarding_error = Some(error);
                    cancel.cancel();
                    break;
                }
            }
            _ = &mut cancelled, if !cancellation_seen => {
                cancellation_seen = true;
                cancel.cancel();
            }
        }
    }

    // 观察者失效时先解除事件通道背压，再等待生成任务，不能遗留后台生产者
    drop(events);
    let result = task
        .await
        .map_err(|error| Error::Model(error.to_string()))
        .and_then(|result| result);
    if let Some(error) = forwarding_error {
        return Ok(Effect::failed(error, None));
    }
    let encoded = serde_json::to_string(&result)
        .map_err(|error| composition_compat::Error::Script(error.to_string()))?;
    Ok(Effect::read(Wire::String(encoded)))
}
/// 同一契约可由Lua或原生动态模块提供，此客户端不依赖实现语言
pub fn client(application: Application, alias: &str) -> Rc<dyn Model> {
    Rc::new(ServiceModel {
        application,
        interface: interface(alias),
    })
}
struct ServiceModel {
    application: Application,
    interface: String,
}
pub(crate) async fn count(application: &Application, alias: &str, text: String) -> Result<usize> {
    let name = interface(alias);
    let scope = application
        .scope("model.count", vec![name.clone()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(&name).await.map_err(bridge)?;
        let Wire::Unsigned(value) = scope
            .call(&object, "tokens", vec![Wire::String(text)])
            .await
            .map_err(bridge)?
        else {
            return Err(Error::Protocol("模型计数必须返回无符号整数".into()));
        };
        usize::try_from(value).map_err(|_| Error::ContextBudgetExceeded)
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}
struct CancelOnDrop(
    CancellationToken,
    Rc<RefCell<Option<mpsc::Sender<ModelEvent>>>>,
);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
        self.1.borrow_mut().take();
    }
}
impl Model for ServiceModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let application = self.application.clone();
        let interface = self.interface.clone();
        Box::pin(async move {
            let root_cancel = application.cancellation();
            let dependencies = vec![interface.clone(), super::model_budget::INTERFACE.into()];
            let scope = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(Error::Cancelled),
                _ = root_cancel.cancelled() => return Err(Error::Cancelled),
                scope = application.scope("model.request", dependencies) => scope.map_err(bridge)?,
            };
            let request_cancel = cancel.child_token();
            let sender = Rc::new(RefCell::new(Some(events)));
            let _cancel = CancelOnDrop(request_cancel.clone(), sender.clone());
            let owner = scope.context();
            let event_sender = sender.clone();
            let observer = Object::export(
                &application.executor(),
                owner,
                observer_contract(),
                move |_, method, mut args| {
                    let root_cancel = root_cancel.clone();
                    let cancel = request_cancel.clone();
                    let events = event_sender.clone();
                    Box::pin(async move {
                        match method.as_str() {
                            "cancelled" => {
                                tokio::select! {
                                    _ = root_cancel.cancelled() => cancel.cancel(),
                                    _ = cancel.cancelled() => {},
                                }
                                Ok(Effect::read(Wire::Null))
                            }
                            "push" => {
                                let Wire::String(value) = args.remove(0) else {
                                    unreachable!()
                                };
                                let event = serde_json::from_str(&value).map_err(|e| {
                                    composition_compat::Error::Script(e.to_string())
                                })?;
                                let events = events
                                    .borrow()
                                    .as_ref()
                                    .cloned()
                                    .ok_or(composition_compat::Error::Closed)?;
                                tokio::select! {
                                    biased;
                                    _ = root_cancel.cancelled() => return Err(foreign(Error::Cancelled)),
                                    _ = cancel.cancelled() => return Err(foreign(Error::Cancelled)),
                                    result = events.send(event) => {
                                        result.map_err(|_| foreign(Error::Cancelled))?;
                                    }
                                }
                                Ok(Effect::read(Wire::Null))
                            }
                            _ => Err(composition_compat::Error::UnknownMethod(method)),
                        }
                    })
                },
            )
            .map_err(bridge)?;
            let result = async {
                let budget = scope
                    .require(super::model_budget::INTERFACE)
                    .await
                    .map_err(bridge)?;
                let Wire::String(result) = scope
                    .call(
                        &budget,
                        "acquire",
                        vec![
                            Wire::String(interface.clone()),
                            Wire::Object(observer.clone()),
                        ],
                    )
                    .await
                    .map_err(bridge)?
                else {
                    return Err(Error::Protocol("模型配额返回错误类型".into()));
                };
                serde_json::from_str::<Result<()>>(&result)??;
                let model = scope.require(&interface).await.map_err(bridge)?;
                let output = scope
                    .call(
                        &model,
                        "generate",
                        vec![
                            Wire::String(serde_json::to_string(&request)?),
                            Wire::Object(observer),
                        ],
                    )
                    .await
                    .map_err(bridge)?;
                let Wire::String(output) = output else {
                    return Err(Error::Protocol("模型组件返回错误类型".into()));
                };
                serde_json::from_str::<Result<()>>(&output).map_err(Error::from)?
            }
            .await;
            _cancel.0.cancel();
            _cancel.1.borrow_mut().take();
            let cleanup = scope.close().await.map_err(bridge);
            result.and(cleanup)
        })
    }
}
