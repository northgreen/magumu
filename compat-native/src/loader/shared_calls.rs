//! 模块自调用仍经真实宿主caller登记回执，不在SDK内部绕过内核执行副作用
use super::*;

#[derive(Clone)]
struct ActivationInputs {
    session: Rc<Session>,
    first: u64,
    last: u64,
}

async fn activation_input_effect(inputs: ActivationInputs) -> Result<Effect> {
    let undo = Box::new(move |_| {
        Box::pin(release_activation_inputs(inputs)) as composition_compat::LocalFuture<Result<()>>
    });
    Ok(Effect::new(Value::Null, undo))
}

async fn release_activation_inputs(inputs: ActivationInputs) -> Result<()> {
    let ActivationInputs {
        session,
        first,
        last,
    } = inputs;
    if session.fault.borrow().is_some() {
        return Err(Error::NativeProtocol("故障实例仍须保留激活依赖".into()));
    }
    // 先结束表借用再析构对象，GuestLease::drop可能重入ABI。
    let removed = {
        let mut scope = session.scope.borrow_mut();
        ((first + 1)..=last)
            .filter_map(|id| scope.handles.remove(&id))
            .collect::<Vec<_>>()
    };
    drop(removed);
    Ok(())
}

impl Session {
    /// 在业务初始化之前登记依赖释放，因此逆序清理时它最后运行。
    /// 这既保留初始化中产生的回执，也打断同一模块子图的宿主能力自引用。
    pub(super) async fn retain_activation_inputs(
        self: &Rc<Self>,
        caller: &GuestContext,
        executor: &LocalExecutor,
        first: u64,
        last: u64,
    ) -> Result<()> {
        let inputs = ActivationInputs {
            session: self.clone(),
            first,
            last,
        };
        let endpoint =
            executor.endpoint(move |_, _| Box::pin(activation_input_effect(inputs.clone())))?;
        caller.invoke(endpoint, Value::Null).await.map(|_| ())
    }

    pub(super) async fn invoke_guest(
        self: &Rc<Self>,
        caller: &GuestContext,
        arguments: Vec<Wire>,
        scope: &Rc<RefCell<Scope>>,
        executor: &LocalExecutor,
        owner: &composition_core::ActivationOwner,
    ) -> std::result::Result<Wire, String> {
        let result = async {
            let mut arguments = arguments.into_iter();
            let Some(capability @ (Wire::Guest(_) | Wire::Host(_))) = arguments.next() else {
                return Err(Error::ValueType("guest capability"));
            };
            let Some(Wire::String(method)) = arguments.next() else {
                return Err(Error::ValueType("method"));
            };
            let Some(Wire::List(args)) = arguments.next() else {
                return Err(Error::ValueType("arguments"));
            };
            if arguments.next().is_some() {
                return Err(Error::ValueType("arity"));
            }
            let capability = decode(capability, self, scope, executor, owner)?;
            let args = args
                .into_iter()
                .map(|v| decode(v, self, scope, executor, owner))
                .collect::<Result<Vec<_>>>()?;
            match capability {
                Value::Object(object) => object.invoke(caller, &method, args).await,
                Value::Handle(endpoint) if method == "$call" && args.len() == 1 => {
                    caller
                        .invoke(endpoint, args.into_iter().next().unwrap())
                        .await
                }
                _ => Err(Error::ValueType("guest invocation")),
            }
        }
        .await;
        result
            .and_then(|v| encode(v, &mut scope.borrow_mut()))
            .map_err(crate::shared::error::encode)
    }
}
