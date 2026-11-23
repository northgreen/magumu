//! 组件管理器的固定接口；业务失败保留类型化Result，不变成桥接异常
use super::*;
#[cfg(test)]
use composition_compat::ExportObject;
use composition_compat::component_interface;
#[derive(composition_host::Component)]
pub(super) struct ManagerService {
    #[input]
    pub manager: Rc<Manager>,
}
#[component_interface(namespace = "app", name = "components", version = 2)]
impl ManagerService {
    pub async fn trust(&self, path: String) -> composition_compat::Result<Result<String>> {
        Ok(self.manager.approve_full_product(Path::new(&path)).await)
    }
    pub async fn revoke(&self, name: String) -> composition_compat::Result<Result<String>> {
        Ok(self.manager.revoke_full_product(&name).await)
    }
    pub async fn load(&self, path: String) -> composition_compat::Result<Result<String>> {
        Ok(self.manager.load_file(Path::new(&path)).await)
    }
    #[component_method(name = "provider-load")]
    pub async fn provider_load(&self, path: String) -> composition_compat::Result<Result<String>> {
        Ok(self.manager.load_provider(Path::new(&path)).await)
    }
    pub async fn reload(&self, name: String) -> composition_compat::Result<Result<String>> {
        Ok(self.manager.reload(&name).await)
    }
    pub async fn unload(&self, name: String) -> composition_compat::Result<Result<String>> {
        Ok(self.manager.unload(&name).await)
    }
    pub async fn list(&self) -> composition_compat::Result<Result<inventory::Inventory>> {
        Ok(self.manager.list().await)
    }
}
#[cfg(test)]
pub(super) fn contract() -> Contract {
    ManagerService::contract()
}

#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{ComponentValue, Shape};
    #[test]
    fn manager_contract_exposes_business_result() {
        let contract = contract();
        assert_eq!(contract.interface.major, 2);
        for (name, method) in &contract.methods {
            if name == "list" {
                assert!(method.arguments.is_empty());
                assert_eq!(
                    method.output,
                    <Result<inventory::Inventory>>::shape(&mut Default::default())
                );
                continue;
            }
            assert_eq!(method.arguments, vec![Shape::String]);
            assert_eq!(
                method.output,
                <Result<String>>::shape(&mut Default::default())
            );
        }
    }

    #[tokio::test]
    async fn manager_client_keeps_business_errors_and_rejects_retired_scope() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let application = Application::new();
                application.start().await.unwrap();
                let tools = Tools::in_application(application.clone());
                let _manager = Manager::install(application.clone(), tools).await.unwrap();
                let scope = application
                    .scope("manager.test", vec!["app.components/v2".into()])
                    .await
                    .unwrap();
                let object = scope.require("app.components/v2").await.unwrap();
                let client = ManagerServiceClient::new(object, scope.context()).unwrap();

                let result = client.unload("missing".into()).await.unwrap();
                assert!(matches!(result, Err(Error::Unknown(name)) if name == "组件：missing"));
                let inventory = client.list().await.unwrap().unwrap();
                assert!(inventory.modules.is_empty());
                assert!(inventory.retained_code.is_empty());

                scope.close().await.unwrap();
                assert!(client.list().await.is_err());
                drop(client);
                application.shutdown().await.unwrap();
                assert_eq!(application.executor().live_endpoints(), 0);
            })
            .await;
    }
}
