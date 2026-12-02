//! 内置主题注册服务与外置主题定义协议
use crate::scene::highlight::Theme;
use composition_compat::{Result, component_interface, portable::CallEffect};

/// 外置主题定义接口
pub const INTERFACE: &str = "ui.theme_definitions/v1";
/// 宿主主题注册能力
pub const REGISTRY: &str = "ui.theme_registry/v1";
/// 官方主题工厂输入
pub const INPUTS: &str = "ui.official_themes.inputs/v1";

/// 外置模块提供的拥有型主题定义
pub struct ThemeDefinitions;
#[component_interface(
    namespace = "ui",
    name = "theme_definitions",
    version = 1,
    portable
)]
impl ThemeDefinitions {
    /// 返回模块中的主题定义；宿主选择从注册表读取
    pub fn themes(&self) -> Result<Vec<ThemeDefinition>> {
        Ok(Vec::new())
    }
}

/// 一个可注册的命名主题
#[derive(
    Clone,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "ui.theme.definition", version = 1)]
pub struct ThemeDefinition {
    /// 注册名称
    pub name: String,
    /// 完整拥有型配色与样式赋值
    pub theme: Theme,
}

/// 宿主持有主题定义；回执绑定调用组件的生命周期
pub struct ThemeRegistry {
    appearance: super::appearance::Appearance,
}
impl ThemeRegistry {
    /// 装配到当前 Desktop 的主题权威
    pub(crate) fn new(appearance: super::appearance::Appearance) -> Self {
        Self { appearance }
    }
}
#[component_interface(
    namespace = "ui",
    name = "theme_registry",
    version = 1,
    portable
)]
impl ThemeRegistry {
    /// 验证配色并返回由宿主调用通道管理的撤销回执
    pub async fn register(
        &self,
        name: String,
        theme: Theme,
    ) -> Result<CallEffect<()>> {
        let caller = composition_compat::active_context().ok_or(
            composition_compat::Error::InvalidOperation(
                "主题注册须经宿主调用通道".into(),
            ),
        )?;
        let _lease = caller.core_owner().pin_live().await?;
        self.appearance.register_theme(name, theme).await
    }

    /// 返回当前有效名称，包含宿主内置 frappe
    pub fn list(&self) -> Result<Vec<String>> {
        Ok(self.appearance.list())
    }
}
