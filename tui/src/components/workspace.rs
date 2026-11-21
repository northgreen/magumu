//! 默认四Tab装配只初始化一次，不随依赖重新激活覆盖用户布局
use composition_compat::{Contract, ExportObject, GuestContext, component_interface};
use next_agent::{Application, Error, Result};
use std::rc::Rc;
struct DefaultWorkspace {
    control: super::control::ControlClient,
}
#[component_interface(namespace = "ui", name = "workspace", version = 1)]
impl DefaultWorkspace {
    pub async fn select(&self, context: GuestContext, index: u8) -> composition_compat::Result<()> {
        self.control.in_context(context).select(index).await
    }
}
fn contract() -> Contract {
    DefaultWorkspace::contract()
}
pub(super) async fn install(application: &Application, root: &GuestContext) -> Result<()> {
    application
        .provide_in(
            root,
            contract(),
            vec![super::control::INTERFACE.into()],
            move |owner, executor| {
                Box::pin(async move {
                    let control = owner.require_object(super::control::INTERFACE).await?;
                    let control = super::control::ControlClient::new(control, owner.clone())?;
                    control.initialize().await?;
                    Rc::new(DefaultWorkspace { control }).export(&executor, owner)
                })
            },
        )
        .await
        .map_err(|error| Error::Protocol(format!("默认工作区装配失败：{error}")))?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn generated_workspace_keeps_previous_wire_contract() {
        let previous = Contract {
            interface: InterfaceId {
                namespace: "ui".into(),
                name: "workspace".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "select".into(),
                Method {
                    arguments: vec![Shape::Integer {
                        signed: false,
                        bits: 8,
                    }],
                    output: Shape::Null,
                },
            )]),
        };
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
