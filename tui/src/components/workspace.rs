//! 默认四Tab装配只初始化一次，不随依赖重新激活覆盖用户布局
#[cfg(test)]
use composition_compat::{Contract, ExportObject};
use composition_compat::{GuestContext, component_interface};
use composition_host::Application;
use magumu_session_api::{Error, Result};
#[derive(composition_host::Component)]
#[component(initialize=initialize_workspace)]
struct DefaultWorkspace {
    #[inject]
    control: super::control::ControlClient,
}
#[component_interface(namespace = "ui", name = "workspace", version = 1)]
impl DefaultWorkspace {
    pub async fn select(
        &self,
        context: GuestContext,
        index: u8,
    ) -> composition_compat::Result<()> {
        self.control.in_context(context).select(index).await
    }
}
#[cfg(test)]
fn contract() -> Contract {
    DefaultWorkspace::contract()
}
pub(super) async fn install(
    application: &Application,
    root: &GuestContext,
) -> Result<()> {
    application
        .install_in::<DefaultWorkspace>(root, DefaultWorkspaceInputs {})
        .await
        .map_err(|error| {
            Error::Protocol(format!("默认工作区装配失败：{error}"))
        })?;
    Ok(())
}
async fn initialize_workspace(
    instance: DefaultWorkspace,
    _owner: GuestContext,
    _executor: composition_compat::LocalExecutor,
) -> composition_compat::Result<DefaultWorkspace> {
    instance.control.initialize().await?;
    Ok(instance)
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
