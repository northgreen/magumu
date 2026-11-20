//! 发现服务短暂绑定当前Backend，编译工厂则持有独立代次，不形成业务重激活依赖
//!
//! prepare只准备工厂；实例化才运行业务代码。发现入口替换只影响后续prepare，
//! 旧工厂/VM沿原代次完成调用和清理，不迁移对象、不重放脚本顶层副作用
use crate::*;
use composition_compat::{
    Contract, Definition, Effect, Endpoint, Interfaces, Kernel, Object, Value, language as protocol,
};
/// 固定原Backend代次的编译工厂；不是对“当前同名语言服务”的延迟查询
#[derive(Clone)]
pub struct Compiled {
    factory: Object,
    backend: String,
    version: u32,
    request: protocol::Prepare,
}
impl Application {
    /// 校验语言描述、选项与执行限制，再取得受管工厂；缺失Backend直接报错，无静态回退
    pub async fn prepare_language(
        &self,
        name: &str,
        version: u32,
        request: protocol::Prepare,
    ) -> Result<Compiled> {
        request.validate()?;
        let interface = protocol::identity(name, version).key();
        if self.provider(&interface).await?.is_none() {
            return Err(Error::UnknownBackend(format!("{name}/v{version}")));
        }
        let scope = self
            .scope("language.prepare", vec![interface.clone()])
            .await?;
        let result = async {
            let backend = scope.require(&interface).await?;
            let Value::String(description) = scope.call(&backend, "describe", vec![]).await? else {
                return Err(Error::ValueType("language description"));
            };
            let description: protocol::Description = serde_json::from_str(&description)
                .map_err(|e| Error::InvalidDefinition(e.to_string()))?;
            if description.name != name {
                return Err(Error::InvalidDefinition("语言后端名称不匹配".into()));
            }
            description.check(&request)?;
            let Value::Object(factory) = scope
                .call(
                    &backend,
                    "prepare",
                    vec![Value::String(
                        serde_json::to_string(&request)
                            .map_err(|e| Error::InvalidDefinition(e.to_string()))?,
                    )],
                )
                .await?
            else {
                return Err(Error::ValueType("language factory"));
            };
            if factory.fingerprint() != protocol::factory_contract().fingerprint()? {
                return Err(Error::ContractMismatch("language factory".into()));
            }
            let mut request = request;
            request.source.clear();
            Ok(Compiled {
                factory,
                backend: name.into(),
                version,
                request,
            })
        }
        .await;
        let cleanup = scope.close().await;
        result.and_then(|compiled| cleanup.map(|_| compiled))
    }
}
impl Compiled {
    pub fn endpoint(&self, application: &Application, interfaces: Interfaces) -> Result<Endpoint> {
        let compiled = self.clone();
        let app = application.clone();
        application.executor().endpoint(move |caller, _| {
            let compiled = compiled.clone();
            let app = app.clone();
            let interfaces = interfaces.clone();
            Box::pin(async move {
                let caller = caller.with_interfaces(interfaces.clone());
                let lease = compiled.factory.pin_owner().await?;
                let lease = std::rc::Rc::new(std::cell::RefCell::new(Some(lease)));
                let guard = app.executor().endpoint(move |_, _| {
                    let lease = lease.clone();
                    Box::pin(async move {
                        Ok(Effect::new(
                            Value::Null,
                            Box::new(move |_| {
                                Box::pin(async move {
                                    lease.borrow_mut().take();
                                    Ok(())
                                })
                            }),
                        ))
                    })
                })?;
                // 最先登记、最后释放，确保根关闭时语言代次晚于VM逆操作结束
                caller.invoke(guard, Value::Null).await?;
                let mut loader = composition_compat::Loader::new(app.executor(), interfaces);
                loader.backend(
                    &compiled.backend,
                    Forward {
                        application: app.clone(),
                        compiled: compiled.clone(),
                    },
                )?;
                let loader = std::rc::Rc::new(loader);
                let kernel = Kernel::new(loader, app.executor()).context(caller.clone())?;
                let output = compiled
                    .factory
                    .invoke(&caller, "instantiate", vec![Value::Object(kernel)])
                    .await?;
                Ok(Effect::read(protocol::bind_value(
                    &app.executor(),
                    caller,
                    output,
                )?))
            })
        })
    }
    pub fn component(
        &self,
        application: &Application,
        definition: Definition,
        interfaces: Interfaces,
    ) -> Result<composition_core::Component> {
        let loader = composition_compat::Loader::new(application.executor(), interfaces.clone());
        loader.from_factory(definition, self.endpoint(application, interfaces)?)
    }
}
struct Forward {
    application: Application,
    compiled: Compiled,
}
impl composition_compat::Backend for Forward {
    fn load(
        &self,
        executor: &composition_compat::LocalExecutor,
        definition: &Definition,
    ) -> Result<Endpoint> {
        let application = self.application.clone();
        let compiled = self.compiled.clone();
        let definition = definition.clone();
        executor.endpoint(move |context, _| {
            let (application, compiled, definition) =
                (application.clone(), compiled.clone(), definition.clone());
            Box::pin(async move {
                let mut request = compiled.request.clone();
                request.name = definition.name;
                request.source = definition.source;
                let next = application
                    .prepare_language(&compiled.backend, compiled.version, request)
                    .await?;
                let endpoint = next.endpoint(&application, context.interfaces())?;
                let value = context.invoke(endpoint, Value::Null).await?;
                Ok(Effect::read(value))
            })
        })
    }
}
/// 原生Backend发布入口可退役；由工厂及回调持有的代码Scope不随入口消失
pub fn retain(
    scope: Scope,
    executor: composition_compat::LocalExecutor,
    object: Object,
) -> Result<Object> {
    let contract: Contract = object.contract().clone();
    let local = executor.clone();
    Object::export(
        &executor,
        scope.context(),
        contract,
        move |caller, method, args| {
            let (scope, executor, object) = (scope.clone(), local.clone(), object.clone());
            Box::pin(async move {
                let value = object.invoke(&caller, &method, args).await?;
                Ok(Effect::read(retain_value(scope, executor, value)?))
            })
        },
    )
}
pub fn discovery(
    executor: &composition_compat::LocalExecutor,
    owner: composition_compat::GuestContext,
    object: Object,
) -> Result<Object> {
    Object::export(
        executor,
        owner,
        object.contract().clone(),
        move |caller, method, args| {
            let object = object.clone();
            Box::pin(async move { Ok(Effect::read(object.invoke(&caller, &method, args).await?)) })
        },
    )
}
fn retain_value(
    scope: Scope,
    executor: composition_compat::LocalExecutor,
    value: Value,
) -> Result<Value> {
    Ok(match value {
        Value::Object(object) => Value::Object(retain(scope, executor, object)?),
        Value::Handle(endpoint) => {
            let local = executor.clone();
            Value::Handle(executor.endpoint(move |caller, input| {
                let (scope, executor, endpoint) = (scope.clone(), local.clone(), endpoint.clone());
                Box::pin(async move {
                    let _pin = scope.context().pin_installed().await?;
                    let value = caller.invoke(endpoint, input).await?;
                    Ok(Effect::read(retain_value(scope, executor, value)?))
                })
            })?)
        }
        other => other,
    })
}
