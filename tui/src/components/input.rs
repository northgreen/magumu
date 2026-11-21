//! 输入路由只转交，所有界面写入由Desktop控制接口执行
use super::desktop::InputAction;
use crate::Bindings;
use composition_compat::{
    Contract, ExportObject, GuestContext, Object, Value as Wire, component_interface,
};
use next_agent::{Application, Error, Result};
use std::rc::Rc;
struct InputService {
    control: Object,
    bindings: Bindings,
}
#[component_interface(namespace = "ui", name = "input", version = 1)]
impl InputService {
    pub async fn dispatch(
        &self,
        caller: GuestContext,
        input: String,
    ) -> composition_compat::Result<String> {
        let action: InputAction = serde_json::from_str(&input)
            .map_err(|error| composition_compat::Error::InvalidOperation(error.to_string()))?;
        // 物理键只由统一Keymap解释，旧配置已在安装时转换成Action绑定
        let _ = &self.bindings;
        let input = serde_json::to_string(&action)
            .map_err(|error| composition_compat::Error::InvalidOperation(error.to_string()))?;
        let output = self
            .control
            .invoke(&caller, "dispatch", vec![Wire::String(input)])
            .await?;
        let Wire::String(output) = output else {
            return Err(composition_compat::Error::ValueType(
                "input dispatch result",
            ));
        };
        Ok(output)
    }
}
pub(super) fn contract() -> Contract {
    InputService::contract()
}
pub(super) async fn install(
    application: &Application,
    root: &GuestContext,
    bindings: Bindings,
) -> Result<()> {
    application
        .provide_in(
            root,
            contract(),
            vec![super::control::INTERFACE.into()],
            move |owner, executor| {
                let bindings = bindings.clone();
                Box::pin(async move {
                    let control = owner.require_object(super::control::INTERFACE).await?;
                    Rc::new(InputService { control, bindings }).export(&executor, owner)
                })
            },
        )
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
        let previous = Contract {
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
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
