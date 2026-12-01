//! 主题组件向宿主注册配色，注册回执随调用组件退役撤销
use crate::scene::highlight::Theme;
use composition_compat::{GuestContext, Result, TypedEffect, component_interface};
use std::rc::Rc;

/// 旧目录的精确接口身份，供已有组件契约兼容
pub const INTERFACE: &str = "ui.theme_catalog/v1";
/// 主题注册能力的精确接口身份
pub const REGISTRY: &str = "ui.theme_registry/v1";
/// 官方 Component 工厂的空输入记录身份
pub const INPUTS: &str = "ui.official_themes.inputs/v1";
/// 旧目录实现的业务入口
pub type Lookup = Rc<dyn Fn(&str) -> magumu_agent::Result<Theme>>;

/// 兼容已有模块的只读目录；主题选择直接使用宿主注册表
pub struct ThemeCatalog {
    lookup: Lookup,
}
impl ThemeCatalog {
    /// 注入已有目录实现
    pub fn new(lookup: Lookup) -> Self {
        Self { lookup }
    }
}
#[component_interface(namespace = "ui", name = "theme_catalog", version = 1, portable)]
impl ThemeCatalog {
    /// 读取完整拥有型主题
    pub fn theme(&self, name: String) -> Result<magumu_agent::Result<Theme>> {
        Ok((self.lookup)(&name))
    }
}

/// 宿主持有主题定义；提供者只在激活期间拥有注册项
pub struct ThemeRegistry {
    appearance: super::appearance::Appearance,
}
impl ThemeRegistry {
    /// 装配到当前 Desktop 的主题权威
    pub(crate) fn new(appearance: super::appearance::Appearance) -> Self {
        Self { appearance }
    }
}
// 注册入口由宿主实现，使用真实调用者租约及受管撤销回执。
#[component_interface(namespace = "ui", name = "theme_registry", version = 1)]
impl ThemeRegistry {
    /// 验证调用者及配色，返回撤销本次注册的受管回执
    pub async fn register(
        &self,
        caller: GuestContext,
        name: String,
        theme: Theme,
    ) -> Result<TypedEffect<()>> {
        let _lease = caller.core_owner().pin_live().await?;
        self.appearance.register_theme(name, theme).await
    }

    /// 返回当前有效的主题名称，包含宿主内置默认主题
    pub fn list(&self) -> Result<Vec<String>> {
        Ok(self.appearance.list())
    }
}

/// 用原调用域读取扩展主题，返回前排空短作用域和模块代码租约。
pub(crate) async fn resolve(
    application: &composition_host::Application,
    parent: &GuestContext,
    name: &str,
) -> Result<Theme> {
    let scope = application
        .scope_in(parent, "ui.theme.catalog", vec![INTERFACE.into()])
        .await?;
    let result = async {
        let object = scope.require(INTERFACE).await?;
        let client = ThemeCatalogClient::new(object, scope.context())?;
        client
            .theme(name.into())
            .await?
            .map_err(|error| composition_compat::Error::Script(error.to_string()))
    }
    .await;
    let closed = scope.close().await;
    let theme = result?;
    closed?;
    Ok(theme)
}
