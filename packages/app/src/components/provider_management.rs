//! Provider 配置目录与显式恢复入口；环境值只由认证边界读取。
use super::*;
use magumu_run_controller::components::providers::{self, Readiness};

impl Manager {
    /// 设置获胜 Provider 数组的配置来源；来源图中数组整体替换。
    pub fn set_provider_source(&self, source: &Path) {
        for provider in self.provider_inventory.borrow_mut().values_mut() {
            provider.source = source.display().to_string();
        }
    }
    pub(super) fn record_provider(
        &self,
        provider: &ProviderConfig,
        source: String,
    ) {
        let state = match providers::readiness(provider) {
            Readiness::Ready => inventory::ProviderState::Available,
            Readiness::MissingCredential(name) => {
                inventory::ProviderState::MissingCredential(name)
            }
        };
        self.provider_inventory.borrow_mut().insert(
            provider.name.clone(),
            inventory::Provider {
                name: provider.name.clone(),
                source,
                models: provider
                    .models
                    .iter()
                    .map(|m| provider.model_id(m))
                    .collect(),
                state,
            },
        );
    }

    pub(super) fn provider_notice(&self, name: &str) -> String {
        let inventory = self.provider_inventory.borrow();
        let provider = &inventory[name];
        match &provider.state {
            inventory::ProviderState::Available => {
                format!("Provider {name} 已加载")
            }
            inventory::ProviderState::MissingCredential(variable) => format!(
                "Provider {name} 已停用：缺少凭据变量 {variable}；\
                 /provider reload {name} 读取当前进程环境，父shell更新后请重启"
            ),
            inventory::ProviderState::ActivationFailed(kind) => {
                format!("Provider {name} 激活失败：{kind}")
            }
        }
    }

    pub(super) async fn reload_provider(&self, name: &str) -> Result<String> {
        let _operation = self.operations.lock().await;
        let provider = self
            .providers
            .borrow()
            .get(name)
            .cloned()
            .ok_or_else(|| Error::Unknown(format!("Provider：{name}")))?;
        // 先验证配置与接口；缺凭据也不能掩盖坏 Schema 或缺失 Adapter。
        providers::prepare(&self.application, &provider).await?;
        if let Readiness::MissingCredential(variable) =
            providers::readiness(&provider)
        {
            return Err(Error::Configuration(format!(
                "Provider {name} 候选缺少凭据变量 {variable}；保留原实例；\
                 当前进程看不到父shell更新时请重启"
            )));
        }
        let available =
            magumu_run_controller::components::model_directory::snapshot(
                &self.application,
            )
            .await?;
        if provider.models.iter().any(|model| {
            available
                .iter()
                .any(|entry| entry.alias == provider.model_id(model))
        }) {
            return Ok(format!(
                "Provider {name} 当前实例仍可用；凭据更新请重启，\
                 在途请求继续使用原实例"
            ));
        }
        self.activate_provider(&provider).await?;
        let source = self.provider_inventory.borrow()[name].source.clone();
        self.record_provider(&provider, source);
        Ok(self.provider_notice(name))
    }

    async fn activate_provider(&self, provider: &ProviderConfig) -> Result<()> {
        if let Some(protect) = self.credential_protector.borrow().clone() {
            protect(provider)?;
        } else if provider.api_key_env.is_some() {
            return Err(Error::Configuration(
                "宿主未安装凭据脱敏登记器".into(),
            ));
        }
        let result = providers::install(
            &self.application,
            std::slice::from_ref(provider),
        )
        .await;
        if let Err(error) = result {
            if let Some(entry) =
                self.provider_inventory.borrow_mut().get_mut(&provider.name)
            {
                entry.state = inventory::ProviderState::ActivationFailed(
                    error.kind().into(),
                );
            }
            return Err(error);
        }
        Ok(())
    }
}
