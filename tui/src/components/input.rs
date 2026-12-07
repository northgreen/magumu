//! 输入路由只转交，所有界面写入由Desktop控制接口执行
use super::desktop::InputAction;
use crate::Bindings;
#[cfg(test)]
use composition_compat::{Contract, ExportObject};
use composition_compat::{GuestContext, component_interface};
use composition_host::Application;
use magumu_session_api::{Error, Result};
#[derive(composition_host::Component)]
struct InputService {
    #[inject]
    control: super::control::ControlClient,
    #[input]
    bindings: Bindings,
}
#[component_interface(namespace = "ui", name = "input", version = 2)]
impl InputService {
    pub async fn dispatch(
        &self,
        caller: GuestContext,
        action: InputAction,
    ) -> composition_compat::Result<Result<super::desktop::InputReply>> {
        // 物理键只由统一Keymap解释，旧配置已在安装时转换成Action绑定
        let _ = &self.bindings;
        self.control.in_context(caller).dispatch(action).await
    }
}
#[cfg(test)]
pub(super) fn contract() -> Contract {
    InputService::contract()
}
pub(super) async fn install(
    application: &Application,
    root: &GuestContext,
    bindings: Bindings,
) -> Result<()> {
    application
        .install_in::<InputService>(root, InputServiceInputs { bindings })
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn generated_input_keeps_previous_wire_contract() {
        let mut previous = Contract {
            interface: InterfaceId {
                namespace: "ui".into(),
                name: "input".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "dispatch".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::String,
                },
            )]),
        };
        use composition_compat::ComponentValue;
        previous.interface.major = 2;
        let mut types = BTreeMap::new();
        previous.methods.get_mut("dispatch").unwrap().arguments =
            vec![InputAction::shape(&mut types)];
        previous.methods.get_mut("dispatch").unwrap().output =
            Result::<super::super::desktop::InputReply>::shape(&mut types);
        previous.types = types;
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
