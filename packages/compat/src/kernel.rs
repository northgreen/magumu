//! 内核能力通过普通自描述Object导出，语言后端无需逐能力维护一套绑定
use crate::*;
use composition_core::View;
use std::{collections::BTreeMap, rc::Rc};
mod reflection;

/// 同一Loader/Executor上的受限内核对象工厂，不导出全局Runtime管理权
#[derive(Clone)]
pub struct Kernel {
    loader: Rc<Loader>,
    executor: LocalExecutor,
}
fn id(name: &str) -> InterfaceId {
    InterfaceId {
        namespace: "composition".into(),
        name: name.into(),
        major: 3,
    }
}
fn contract(name: &str, methods: Vec<(&str, Vec<Shape>, Shape)>) -> Contract {
    let mut types = BTreeMap::new();
    Contract::shape(&mut types);
    Definition::shape(&mut types);
    Contract {
        interface: id(name),
        types,
        methods: methods
            .into_iter()
            .map(|(n, arguments, output)| {
                (n.into(), Method { arguments, output })
            })
            .collect(),
    }
}
fn string(value: Value) -> Result<String> {
    if let Value::String(s) = value {
        Ok(s)
    } else {
        Err(Error::ValueType("string"))
    }
}
fn callback(value: Value) -> Result<Endpoint> {
    if let Value::Handle(v) = value {
        Ok(v)
    } else {
        Err(Error::ValueType("callback"))
    }
}
impl Kernel {
    /// 复用宿主的本地加载器和执行器，不创建第二个状态权威
    pub fn new(loader: Rc<Loader>, executor: LocalExecutor) -> Self {
        Self { loader, executor }
    }
    /// 导出绑定owner的上下文能力；解析目录来自owner，资源仍归真实caller
    ///
    /// 返回对象受相同代次和契约检查；后端不能借此取得全局shutdown权限
    pub fn context(&self, owner: GuestContext) -> Result<Object> {
        let directory = owner.interfaces();
        let binding = owner.clone();
        let kernel = self.clone();
        let definition = contract(
            "context",
            vec![
                ("identity", vec![], Shape::String),
                (
                    "epoch",
                    vec![],
                    Shape::Integer {
                        signed: false,
                        bits: 64,
                    },
                ),
                ("view", vec![], Shape::Object(id("view"))),
                (
                    "describe",
                    vec![Shape::String],
                    Shape::Ref("composition.contract/v2".into()),
                ),
                (
                    "describe_metadata",
                    vec![Shape::String],
                    Shape::Ref("composition.contract/v2".into()),
                ),
                ("require", vec![Shape::String], Shape::Dynamic),
                ("get_optional", vec![Shape::String], Shape::Dynamic),
                ("capability", vec![Shape::String], Shape::Dynamic),
                ("call", vec![Shape::String, Shape::Dynamic], Shape::Dynamic),
                (
                    "invoke_object",
                    vec![
                        Shape::Dynamic,
                        Shape::String,
                        Shape::List(Box::new(Shape::Dynamic)),
                    ],
                    Shape::Dynamic,
                ),
                (
                    "invoke",
                    vec![Shape::Callable, Shape::Dynamic],
                    Shape::Dynamic,
                ),
                ("provide", vec![Shape::String, Shape::Callable], Shape::Null),
                ("defer", vec![Shape::Callable], Shape::Null),
                (
                    "task",
                    vec![Shape::Callable, Shape::Dynamic],
                    Shape::Object(id("task")),
                ),
                (
                    "stream",
                    vec![Shape::Integer {
                        signed: false,
                        bits: 32,
                    }],
                    Shape::Object(id("stream")),
                ),
            ],
        );
        Object::export(
            &self.executor,
            owner,
            definition,
            move |ctx, method, args| {
                let ctx = ctx.with_interfaces(directory.clone());
                let args_bound = args
                    .into_iter()
                    .map(|value| {
                        crate::language::bind_value(
                            &kernel.executor,
                            binding.clone(),
                            value,
                        )
                    })
                    .collect::<Result<Vec<_>>>();
                let binding = binding.clone();
                let kernel = kernel.clone();
                Box::pin(Self::dispatch_context(
                    kernel, ctx, binding, args_bound, method,
                ))
            },
        )
    }

    /// 目录来自代码owner，ctx保留实际caller；绑定入参与结果时不转移能力签发者。
    async fn dispatch_context(
        kernel: Self,
        ctx: GuestContext,
        binding: GuestContext,
        args_bound: Result<Vec<Value>>,
        method: String,
    ) -> Result<Effect> {
        let mut args = args_bound?;
        let result = match method.as_str() {
            "epoch" => Ok(Effect::read(Value::Unsigned(ctx.identity().epoch))),
            "identity" => {
                Ok(Effect::read(Value::String(format!("{:?}", ctx.identity()))))
            }
            "view" => Ok(Effect::read(Value::Object(
                kernel.view(ctx.clone(), ctx.view())?,
            ))),
            "describe" => Ok(Effect::read(
                ctx.describe(&string(args.remove(0))?)?.into_value()?,
            )),
            "describe_metadata" => Ok(Effect::read(
                ctx.interfaces()
                    .describe_metadata(&string(args.remove(0))?)?
                    .into_value()?,
            )),
            "require" => Ok(Effect::read(Value::Object(
                ctx.require_object(&string(args.remove(0))?).await?,
            ))),
            "get_optional" => Ok(Effect::read(
                ctx.require_optional_object(&string(args.remove(0))?)
                    .await?
                    .map(Value::Object)
                    .unwrap_or(Value::Null),
            )),
            "capability" => Ok(Effect::read(Value::Object(
                ctx.interfaces().capability(&string(args.remove(0))?)?,
            ))),
            "call" => {
                let name = string(args.remove(0))?;
                let output = ctx.call(&name, args.remove(0)).await?;
                Ok(Effect::read(output))
            }
            "invoke_object" => {
                let Value::Object(object) = args.remove(0) else {
                    return Err(Error::ValueType("object"));
                };
                let method = string(args.remove(0))?;
                let Value::List(arguments) = args.remove(0) else {
                    unreachable!()
                };
                Ok(Effect::read(object.invoke(&ctx, &method, arguments).await?))
            }
            "invoke" => {
                let endpoint = callback(args.remove(0))?;
                Ok(Effect::read(ctx.invoke(endpoint, args.remove(0)).await?))
            }
            "provide" => {
                let name = string(args.remove(0))?;
                ctx.provide(&name, callback(args.remove(0))?).await?;
                Ok(Effect::read(Value::Null))
            }
            "defer" => {
                let endpoint = callback(args.remove(0))?;
                Ok(Effect::new(
                    Value::Null,
                    Box::new(move |cleanup| {
                        Box::pin(async move {
                            cleanup.invoke(endpoint, Value::Null).await?;
                            Ok(())
                        })
                    }),
                ))
            }
            "task" => {
                let endpoint = callback(args.remove(0))?;
                let input = args.remove(0);
                let caller = ctx.clone();
                let task = TaskHandle::spawn(move |cancel| {
                    Box::pin(async move {
                        if cancel.is_cancelled() {
                            return Err(Error::Closed);
                        }
                        tokio::select! {
                            biased;
                            _ = cancel.cancelled() => Err(Error::Closed),
                            result = caller.invoke(endpoint, input) => result,
                        }
                    })
                });
                let object = kernel.task(ctx, task.clone())?;
                Ok(Effect::new(
                    Value::Object(object),
                    Box::new(move |_| {
                        Box::pin(async move {
                            task.cancel();
                            let _ = task.result().await;
                            Ok(())
                        })
                    }),
                ))
            }
            "stream" => {
                let Value::Unsigned(capacity) = args.remove(0) else {
                    unreachable!()
                };
                if capacity > 65_536 {
                    return Err(Error::InvalidDefinition(
                        "流容量不得超过65536".into(),
                    ));
                }
                let (tx, stream) = StreamHandle::bounded(
                    capacity
                        .try_into()
                        .map_err(|_| Error::ValueType("capacity"))?,
                )?;
                let object = kernel.stream(ctx, tx, stream.clone())?;
                Ok(Effect::new(
                    Value::Object(object),
                    Box::new(move |_| {
                        Box::pin(async move {
                            stream.close();
                            Ok(())
                        })
                    }),
                ))
            }
            _ => Err(Error::UnknownMethod(method)),
        }?;
        let value = result.value.and_then(|value| {
            crate::language::bind_value(&kernel.executor, binding, value)
        });
        Ok(Effect {
            value,
            undo: result.undo,
        })
    }
    fn view(&self, owner: GuestContext, view: View) -> Result<Object> {
        let kernel = self.clone();
        let definition = contract(
            "view",
            vec![
                ("isolate", vec![Shape::String], Shape::Object(id("view"))),
                (
                    "intercept",
                    vec![Shape::String, Shape::Dynamic],
                    Shape::Object(id("view")),
                ),
                (
                    "spawn",
                    vec![Shape::Ref("composition.definition/v3".into())],
                    Shape::Object(id("fiber")),
                ),
                ("update", vec![Shape::String, Shape::Dynamic], Shape::Null),
            ],
        );
        Object::export(
            &self.executor,
            owner,
            definition,
            move |ctx, method, args| {
                let kernel = kernel.clone();
                let view = view.clone();
                Box::pin(Self::dispatch_view(kernel, view, ctx, method, args))
            },
        )
    }

    /// View只派生调用者已获授的目录，子组件的退役仍由父代次约束。
    async fn dispatch_view(
        kernel: Self,
        view: View,
        ctx: GuestContext,
        method: String,
        mut args: Vec<Value>,
    ) -> Result<Effect> {
        match method.as_str() {
            "update" => {
                let name = string(args.remove(0))?;
                ctx.update_intercept(&view, &name, args.remove(0))?;
                Ok(Effect::read(Value::Null))
            }
            "intercept" => {
                let name = string(args.remove(0))?;
                let view = ctx.intercept(&view, &name, args.remove(0))?;
                Ok(Effect::read(Value::Object(kernel.view(ctx, view)?)))
            }
            "isolate" => {
                let view = ctx.isolate(
                    &view,
                    &string(args.remove(0))?,
                    composition_core::RealmId::new(),
                )?;
                Ok(Effect::read(Value::Object(kernel.view(ctx, view)?)))
            }
            "spawn" => {
                let definition = Definition::from_value(args.remove(0))?;
                let component = kernel.loader.load(definition)?;
                let child = ctx.spawn(component, view).await?;
                let object = Object::export(
                    &kernel.executor,
                    ctx,
                    contract("fiber", vec![("retire", vec![], Shape::Null)]),
                    move |caller, _, _| {
                        Box::pin(async move {
                            caller.retire_child(child).await?;
                            Ok(Effect::read(Value::Null))
                        })
                    },
                )?;
                Ok(Effect::read(Value::Object(object)))
            }
            _ => Err(Error::UnknownMethod(method)),
        }
    }
    fn task(&self, owner: GuestContext, task: TaskHandle) -> Result<Object> {
        Object::export(
            &self.executor,
            owner,
            contract(
                "task",
                vec![
                    ("result", vec![], Shape::Dynamic),
                    ("cancel", vec![], Shape::Null),
                ],
            ),
            move |_, method, _| {
                let task = task.clone();
                Box::pin(async move {
                    match method.as_str() {
                        "result" => Ok(Effect::read(task.result().await?)),
                        "cancel" => {
                            task.cancel();
                            Ok(Effect::read(Value::Null))
                        }
                        _ => Err(Error::UnknownMethod(method)),
                    }
                })
            },
        )
    }
    fn stream(
        &self,
        owner: GuestContext,
        sender: StreamSender,
        stream: StreamHandle,
    ) -> Result<Object> {
        Object::export(
            &self.executor,
            owner,
            contract(
                "stream",
                vec![
                    ("send", vec![Shape::Dynamic], Shape::Null),
                    ("next", vec![], Shape::Dynamic),
                    ("close", vec![], Shape::Null),
                ],
            ),
            move |_, method, mut args| {
                let (sender, stream) = (sender.clone(), stream.clone());
                Box::pin(async move {
                    match method.as_str() {
                        "send" => {
                            sender.send(Ok(args.remove(0))).await?;
                            Ok(Effect::read(Value::Null))
                        }
                        "next" => {
                            Ok(Effect::read(match stream.next().await? {
                                Some(value) => Value::Variant {
                                    type_name: "StreamItem".into(),
                                    case: "item".into(),
                                    value: Box::new(value),
                                },
                                None => Value::Variant {
                                    type_name: "StreamItem".into(),
                                    case: "end".into(),
                                    value: Box::new(Value::Null),
                                },
                            }))
                        }
                        "close" => {
                            stream.close();
                            Ok(Effect::read(Value::Null))
                        }
                        _ => Err(Error::UnknownMethod(method)),
                    }
                })
            },
        )
    }
}
