//! 组件管理器的固定wire接口；业务失败保留在JSON Result内，不变成桥接异常
use super::*;
#[cfg(test)]
use composition_compat::ExportObject;
use composition_compat::component_interface;
#[derive(composition_host::Component)]
pub(super) struct ManagerService {
    #[input]
    pub manager: Rc<Manager>,
}
#[component_interface(namespace = "app", name = "components", version = 1)]
impl ManagerService {
    pub async fn load(&self, path: String) -> composition_compat::Result<String> {
        encode(self.manager.load_file(Path::new(&path)).await)
    }
    #[component_method(name = "provider-load")]
    pub async fn provider_load(&self, path: String) -> composition_compat::Result<String> {
        encode(self.manager.load_provider(Path::new(&path)).await)
    }
    pub async fn reload(&self, name: String) -> composition_compat::Result<String> {
        encode(self.manager.reload(&name).await)
    }
    pub async fn unload(&self, name: String) -> composition_compat::Result<String> {
        encode(self.manager.unload(&name).await)
    }
    pub async fn list(&self, _argument: String) -> composition_compat::Result<String> {
        encode(self.manager.list().await)
    }
}
fn encode(result: Result<String>) -> composition_compat::Result<String> {
    serde_json::to_string(&result).map_err(foreign)
}
#[cfg(test)]
pub(super) fn contract() -> Contract {
    ManagerService::contract()
}

#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    #[test]
    fn generated_manager_keeps_independent_previous_contract() {
        let previous = Contract {
            interface: InterfaceId {
                namespace: "app".into(),
                name: "components".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: ["load", "reload", "unload", "list", "provider-load"]
                .into_iter()
                .map(|name| {
                    (
                        name.into(),
                        Method {
                            arguments: vec![Shape::String],
                            output: Shape::String,
                        },
                    )
                })
                .collect(),
        };
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
