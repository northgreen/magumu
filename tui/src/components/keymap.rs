//! Keymap定义服务；只发布已编译规则，输入状态仍由Desktop单写者维护
use composition_compat::{Contract, ExportObject, GuestContext, component_interface};
use next_agent::{Application, Error, Result};
use std::{cell::RefCell, rc::Rc};
pub const INTERFACE: &str = "ui.keymaps/v1";
#[cfg(test)]
mod contract_tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn generated_keymap_service_keeps_previous_wire_contract() {
        let previous = Contract {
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
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
struct KeymapService {
    directory: Rc<RefCell<crate::keymap::registry::Directory>>,
}
#[component_interface(namespace = "ui", name = "keymaps", version = 1)]
impl KeymapService {
    pub fn snapshot(&self) -> composition_compat::Result<String> {
        serde_json::to_string(&self.directory.borrow().compiled.config)
            .map_err(|error| composition_compat::Error::InvalidOperation(error.to_string()))
    }
}
pub(super) use super::keymap_buffer::bind as bind_buffer;
pub fn contract() -> Contract {
    KeymapService::contract()
}
pub(super) async fn install(
    app: &Application,
    root: &GuestContext,
    directory: Rc<RefCell<crate::keymap::registry::Directory>>,
) -> Result<()> {
    app.provide_in(
        root,
        contract(),
        vec![super::action_registry::INTERFACE.into()],
        move |owner, executor| {
            let directory = directory.clone();
            Box::pin(async move { Rc::new(KeymapService { directory }).export(&executor, owner) })
        },
    )
    .await
    .map_err(|error| Error::Protocol(error.to_string()))?;
    Ok(())
}
