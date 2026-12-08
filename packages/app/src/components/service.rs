//! 组件管理器的固定接口；业务失败保留类型化Result，不变成桥接异常
//!
//! 只转交注入的 Manager，不建立另一份目录；生成客户端固定 app.components/v3
//! 命令与其他可信调用都必须经宿主授予该服务，模型工具不自动获得它
use super::*;
#[cfg(test)]
use composition_compat::ExportObject;
use composition_compat::component_interface;
#[derive(composition_host::Component)]
/// 管理器的固定契约门面；不持有另一份模块或信任状态
pub(super) struct ManagerService {
    #[input]
    /// 应用内唯一受管模块目录与变更入口
    pub manager: Rc<Manager>,
}
#[component_interface(namespace = "app", name = "components", version = 3)]
impl ManagerService {
    /// 显式持久批准清单主体；业务错误保留在内层 Result
    pub async fn trust(
        &self,
        path: String,
    ) -> composition_compat::Result<Result<String>> {
        Ok(self.manager.approve_full_product(Path::new(&path)).await)
    }
    /// 撤销主体租约并恢复原生门面，不重建稳定业务引擎
    pub async fn revoke(
        &self,
        name: String,
    ) -> composition_compat::Result<Result<String>> {
        Ok(self.manager.revoke_full_product(&name).await)
    }
    /// 从完整清单路径预检并提交候选，保留管理器的 PartialEffects 分类
    pub async fn load(
        &self,
        path: String,
    ) -> composition_compat::Result<Result<String>> {
        Ok(self.manager.load_file(Path::new(&path)).await)
    }
    #[component_method(name = "provider-load")]
    /// 先登记凭据脱敏，再装配和发布 Provider，不调用模型生成
    pub async fn provider_load(
        &self,
        path: String,
    ) -> composition_compat::Result<Result<String>> {
        Ok(self.manager.load_provider(Path::new(&path)).await)
    }
    #[component_method(name = "provider-reload")]
    /// 读取当前进程环境，恢复停用 Provider；失败保留已运行实例。
    pub async fn provider_reload(
        &self,
        name: String,
    ) -> composition_compat::Result<Result<String>> {
        Ok(self.manager.reload_provider(&name).await)
    }
    /// 重载指定受管名称，有文件来源时重读文件
    pub async fn reload(
        &self,
        name: String,
    ) -> composition_compat::Result<Result<String>> {
        Ok(self.manager.reload(&name).await)
    }
    /// 退役受管根，在途对象保留原生代码租约
    pub async fn unload(
        &self,
        name: String,
    ) -> composition_compat::Result<Result<String>> {
        Ok(self.manager.unload(&name).await)
    }
    /// 返回类型化清单，格式化文本仅发生在命令展示层
    pub async fn list(
        &self,
    ) -> composition_compat::Result<Result<inventory::Inventory>> {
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
        assert_eq!(contract.interface.major, 3);
        for (name, method) in &contract.methods {
            if name == "list" {
                assert!(method.arguments.is_empty());
                assert_eq!(
                    method.output,
                    <Result<inventory::Inventory>>::shape(
                        &mut Default::default()
                    )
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
                    .scope("manager.test", vec!["app.components/v3".into()])
                    .await
                    .unwrap();
                let object = scope.require("app.components/v3").await.unwrap();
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
