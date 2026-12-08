//! 只委托取消观察能力，不将CancellationToken跨语言传递
use crate::*;
use composition_compat::{
    ExportObject, GuestContext, LocalExecutor, Object, component_interface,
};
use std::rc::Rc;
use tokio_util::sync::CancellationToken;
/// 本地取消观察的所有权 guard；释放时唤醒所有受管等待。
pub struct Cancellation(
    /// 仅此调用的子 token，释放前可显式唤醒。
    pub CancellationToken,
);
impl Drop for Cancellation {
    fn drop(&mut self) {
        self.0.cancel();
    }
}
/// 调用级只读取消观察者；所有者 guard 在收尾时唤醒等待以排空 Scope
pub struct CancellationService {
    token: CancellationToken,
}
#[component_interface(namespace = "agent", name = "cancellation", version = 1)]
impl CancellationService {
    /// 等待当前调用取消，不授予触发父应用取消的权限
    pub async fn wait(&self) -> composition_compat::Result<()> {
        self.token.cancelled().await;
        Ok(())
    }
}
/// 导出调用级取消观察者；原生 token 留在宿主，跨语言仅传递 Object。
pub fn export(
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
    use composition_compat::{Contract, InterfaceId, Method, Shape};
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
