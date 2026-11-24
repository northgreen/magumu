//! 模块自调用仍经真实宿主caller登记回执，不在SDK内部绕过内核执行副作用
use super::*;
impl Session {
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
