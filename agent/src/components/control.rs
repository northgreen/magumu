//! 只委托取消观察能力，不将CancellationToken跨语言传递
use crate::*;
use composition_compat::{
    ExportObject, GuestContext, InterfaceId, LocalExecutor, Object, component_interface,
};
use std::rc::Rc;
use tokio_util::sync::CancellationToken;
pub(crate) struct Cancellation(pub CancellationToken);
impl Drop for Cancellation {
    fn drop(&mut self) {
        self.0.cancel();
    }
}
pub(crate) struct CancellationService {
    token: CancellationToken,
}
#[component_interface(namespace = "agent", name = "cancellation", version = 1)]
impl CancellationService {
    pub async fn wait(&self) -> composition_compat::Result<()> {
        self.token.cancelled().await;
        Ok(())
    }
}
pub(crate) fn identity() -> InterfaceId {
    CancellationService::contract().interface
}
pub(crate) fn export(
    executor: &LocalExecutor,
    owner: GuestContext,
    parent: &CancellationToken,
) -> Result<(Object, Cancellation)> {
    let token = parent.child_token();
    let guard = Cancellation(token.clone());
    let object = Rc::new(CancellationService { token })
        .export(executor, owner)
        .map_err(|error| Error::Protocol(error.to_string()))?;
    Ok((object, guard))
}
#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{Contract, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn cancellation_keeps_original_wire_contract() {
        let previous = Contract {
            interface: InterfaceId {
                namespace: "agent".into(),
                name: "cancellation".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "wait".into(),
                Method {
                    arguments: vec![],
                    output: Shape::Null,
                },
            )]),
        };
        assert_eq!(
            CancellationService::contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
