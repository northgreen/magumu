//! Keymap定义服务；只发布已编译规则，输入状态仍由Desktop单写者维护
use composition_compat::{
    Contract, ExportObject, GuestContext, component_interface,
};
use composition_host::Application;
use magumu_session_api::{Error, Result};
use std::{cell::RefCell, rc::Rc};
/// 已编译键位定义的只读接口；文件配置仍为version1
pub const INTERFACE: &str = "ui.keymaps/v2";
#[cfg(test)]
mod contract_tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn generated_keymap_service_keeps_previous_wire_contract() {
        let mut previous = Contract {
            interface: InterfaceId {
                namespace: "ui".into(),
                name: "keymaps".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "snapshot".into(),
                Method {
                    arguments: vec![],
                    output: Shape::String,
                },
            )]),
        };
        use composition_compat::ComponentValue;
        previous.interface.major = 2;
        previous.methods.get_mut("snapshot").unwrap().output =
            crate::keymap::Config::shape(&mut previous.types);
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
#[derive(composition_host::Component)]
struct KeymapService {
    #[inject]
    _actions: super::action_registry::ActionRegistryClient,
    #[input]
    directory: Rc<RefCell<crate::keymap::registry::Directory>>,
}
#[component_interface(namespace = "ui", name = "keymaps", version = 2)]
impl KeymapService {
    pub fn snapshot(
        &self,
    ) -> composition_compat::Result<crate::keymap::Config> {
        Ok(self.directory.borrow().compiled.config.clone())
    }
}
pub(super) use super::keymap_buffer::bind as bind_buffer;
/// 返回键位目录快照契约
pub fn contract() -> Contract {
    KeymapService::contract()
}
pub(super) async fn install(
    app: &Application,
    root: &GuestContext,
    directory: Rc<RefCell<crate::keymap::registry::Directory>>,
) -> Result<()> {
    app.install_in::<KeymapService>(root, KeymapServiceInputs { directory })
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?;
    Ok(())
}
