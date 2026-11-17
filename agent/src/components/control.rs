//! 只委托取消观察能力，不将CancellationToken跨语言传递
use crate::*;
use composition_compat::{
    Contract, Effect, GuestContext, InterfaceId, LocalExecutor, Method, Object, Shape,
    Value as Wire,
};
use std::collections::BTreeMap;
use tokio_util::sync::CancellationToken;
pub(crate) struct Cancellation(pub CancellationToken);
impl Drop for Cancellation {
    fn drop(&mut self) {
        self.0.cancel();
    }
}
pub(crate) fn identity() -> InterfaceId {
    InterfaceId {
        namespace: "agent".into(),
        name: "cancellation".into(),
        major: 1,
    }
}
pub(crate) fn export(
    executor: &LocalExecutor,
    owner: GuestContext,
    parent: &CancellationToken,
) -> Result<(Object, Cancellation)> {
    let token = parent.child_token();
    let guard = Cancellation(token.clone());
    let descriptor = Contract {
        interface: identity(),
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "wait".into(),
            Method {
                arguments: vec![],
                output: Shape::Null,
            },
        )]),
    };
    let object = Object::export(executor, owner, descriptor, move |_, _, _| {
        let token = token.clone();
        Box::pin(async move {
            token.cancelled().await;
            Ok(Effect::read(Wire::Null))
        })
    })
    .map_err(|error| Error::Protocol(error.to_string()))?;
    Ok((object, guard))
}
