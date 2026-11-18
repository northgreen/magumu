//! Keymap定义服务；只发布已编译规则，输入状态仍由Desktop单写者维护
use composition_compat::{
    Contract, Effect, GuestContext, InterfaceId, Method, Object, Shape, Value,
};
use next_agent::{Application, Error, Result};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
pub const INTERFACE: &str = "ui.keymaps/v1";
pub(super) use super::keymap_buffer::bind as bind_buffer;
pub fn contract() -> Contract {
    Contract {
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
    }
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
            Box::pin(async move {
                Object::export(&executor, owner, contract(), move |_, _, _| {
                    let directory = directory.clone();
                    Box::pin(async move {
                        Ok(Effect::read(Value::String(
                            serde_json::to_string(&directory.borrow().compiled.config).map_err(
                                |error| {
                                    composition_compat::Error::InvalidOperation(error.to_string())
                                },
                            )?,
                        )))
                    })
                })
            })
        },
    )
    .await
    .map_err(|error| Error::Protocol(error.to_string()))?;
    Ok(())
}
