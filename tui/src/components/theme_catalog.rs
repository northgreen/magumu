//! 扩展主题的固定只读契约；实现与额外色表由官方外置模块提供。
use crate::scene::highlight::Theme;
use composition_compat::{GuestContext, Result, component_interface};
use std::rc::Rc;

/// 扩展主题目录的精确接口身份，不包含主题控制或文件系统能力。
pub const INTERFACE: &str = "ui.theme_catalog/v1";
/// 官方 Component 工厂的空输入记录身份，属于装配合同而非配置版本。
pub const INPUTS: &str = "ui.official_themes.inputs/v1";

/// 目录实现的单一业务入口；宿主只保留契约和转交代码。
pub type Lookup = Rc<dyn Fn(&str) -> magumu_agent::Result<Theme>>;

/// 与外置模块共用的类型化目录门面，不创建应用或隐藏能力。
pub struct ThemeCatalog {
    lookup: Lookup,
}
impl ThemeCatalog {
    /// 注入实现；仅外置模块负责额外主题数据及解析。
    pub fn new(lookup: Lookup) -> Self {
        Self { lookup }
    }
}
#[component_interface(namespace = "ui", name = "theme_catalog", version = 1, portable)]
impl ThemeCatalog {
    /// 读取完整拥有型主题；实际提交与覆盖仍由原 Appearance 管理。
    pub fn theme(&self, name: String) -> Result<magumu_agent::Result<Theme>> {
        Ok((self.lookup)(&name))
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
