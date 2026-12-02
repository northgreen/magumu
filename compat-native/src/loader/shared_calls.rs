//! 模块自调用仍经真实宿主caller登记回执，不在SDK内部绕过内核执行副作用
use super::*;

pub(super) async fn provide_root(
    library: NativeLibrary,
    executor: LocalExecutor,
    caller: GuestContext,
) -> Result<Effect> {
    let object = library.object_async(&executor, caller.clone()).await?;
    caller.provide_object(&executor, object).await?;
    Ok(Effect::read(Value::Null))
}

/// 回调执行期间保留原 owner pin，与对象调用的授权链分别处理
pub(super) async fn invoke_callback(
    lease: Rc<GuestLease>,
    caller: GuestContext,
    value: Value,
    executor: LocalExecutor,
    owner: composition_core::ActivationOwner,
) -> Result<Effect> {
    let session = lease.session.clone();
    let _pin = owner.pin().await?;
    let scope = session.scope.clone();
    let value = session
        .encode_delegated(value, &caller, &scope, &executor)
        .await?;
    let id = session.id();
    session
        .run(
            caller,
            Request::Start {
                request: id,
                target: lease.target,
                method: "$call".into(),
                arguments: vec![value],
            },
            scope,
            executor,
            owner,
        )
        .await
        .or_else(|error| Ok(Effect::failed(error, None)))
}

/// 原始 caller、owner、对象租约随完整调用保留，不在参数转换后丢失
pub(super) async fn invoke_object(
    lease: Rc<GuestLease>,
    caller: GuestContext,
    method: String,
    args: Vec<Value>,
    executor: LocalExecutor,
    owner: composition_core::ActivationOwner,
) -> Result<Effect> {
    let session = lease.session.clone();
    let scope = session.scope.clone();
    let first = scope.borrow().next;
    let arguments = args
        .into_iter()
        .map(|v| encode(v, &mut scope.borrow_mut()))
        .collect::<Result<_>>();
    let last = scope.borrow().next;
    if first != last {
        session
            .retain_call_inputs(&caller, &executor, first, last)
            .await?;
    }
    let arguments = arguments?;
    let id = session.id();
    session
        .run(
            caller,
            Request::Start {
                request: id,
                target: lease.target,
                method,
                arguments,
            },
            scope,
            executor,
            owner,
        )
        .await
        .or_else(|error| Ok(Effect::failed(error, None)))
}

struct DelegatedInputs {
    session: Rc<Session>,
    first: u64,
    last: u64,
    registered: Cell<bool>,
}
impl Drop for DelegatedInputs {
    fn drop(&mut self) {
        // 闭包所有权由 endpoint 随 core 请求转交。未接受或未执行时，
        // 最后一个闭包副本释放即回滚；取消观察不会抢走已接受工作。
        if !self.registered.get() {
            let _ = remove_delegated_inputs(self);
        }
    }
}
async fn delegated_input_effect(inputs: Rc<DelegatedInputs>) -> Result<Effect> {
    inputs.registered.set(true);
    let undo = Box::new(move |_| {
        let cleanup: composition_compat::LocalFuture<Result<()>> =
            Box::pin(release_delegated_inputs(inputs));
        cleanup
    });
    Ok(Effect::new(Value::Null, undo))
}

async fn release_delegated_inputs(inputs: Rc<DelegatedInputs>) -> Result<()> {
    remove_delegated_inputs(&inputs)
}
fn remove_delegated_inputs(inputs: &DelegatedInputs) -> Result<()> {
    let session = &inputs.session;
    if session.fault.borrow().is_some() {
        return Err(Error::NativeProtocol("故障实例仍须保留委托能力".into()));
    }
    // 先结束表借用再析构对象，GuestLease::drop可能重入ABI。
    let removed = {
        let mut scope = session.scope.borrow_mut();
        ((inputs.first + 1)..=inputs.last)
            .filter_map(|id| scope.handles.remove(&id))
            .collect::<Vec<_>>()
    };
    drop(removed);
    Ok(())
}

impl Session {
    /// 进入模块前将能力委托记入真实 caller，后续业务回执先逆序清理。
    /// 委托持续到 caller 作用域清理，跨请求保存不会在当前请求结束失效。
    pub(super) async fn retain_call_inputs(
        self: &Rc<Self>,
        caller: &GuestContext,
        executor: &LocalExecutor,
        first: u64,
        last: u64,
    ) -> Result<()> {
        let inputs = Rc::new(DelegatedInputs {
            session: self.clone(),
            first,
            last,
            registered: Cell::new(false),
        });
        let endpoint = executor.endpoint(move |_, _| {
            Box::pin(delegated_input_effect(inputs.clone()))
        })?;
        caller.invoke(endpoint, Value::Null).await.map(|_| ())
    }

    /// 嵌套返回能力与普通方法参数使用同一作用域边界，不改写身份或授权链
    pub(super) async fn encode_delegated(
        self: &Rc<Self>,
        value: Value,
        caller: &GuestContext,
        scope: &Rc<RefCell<Scope>>,
        executor: &LocalExecutor,
    ) -> Result<Wire> {
        let first = scope.borrow().next;
        let result = encode(value, &mut scope.borrow_mut());
        let last = scope.borrow().next;
        if first != last {
            self.retain_call_inputs(caller, executor, first, last)
                .await?;
        }
        result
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
            let Some(capability @ (Wire::Guest(_) | Wire::Host(_))) =
                arguments.next()
            else {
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
                Value::Object(object) => {
                    object.invoke(caller, &method, args).await
                }
                Value::Handle(endpoint)
                    if method == "$call" && args.len() == 1 =>
                {
                    caller
                        .invoke(endpoint, args.into_iter().next().unwrap())
                        .await
                }
                _ => Err(Error::ValueType("guest invocation")),
            }
        }
        .await;
        match result {
            Ok(value) => {
                self.encode_delegated(value, caller, scope, executor).await
            }
            Err(error) => Err(error),
        }
        .map_err(crate::shared::error::encode)
    }
}
