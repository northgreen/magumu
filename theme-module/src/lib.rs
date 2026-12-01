//! 官方扩展主题实现；与宿主共用固定目录契约与语义映射。
//!
//! 完整色表及旧主题仅链接进此独立动态库；不创建 Application 或读取用户目录。
#![deny(missing_docs)]
mod legacy;
use composition_compat::portable::{CallContext, CallEffect};
use magumu_tui::components::theme_catalog::ThemeRegistryClient;
use magumu_tui::{
    components::theme_provider::{builtin_theme, theme_from_palette},
    scene::highlight::Theme,
};
use std::collections::BTreeMap;

/// 与稳定 ComponentModule 工厂共用声明的官方只读主题组件。
#[derive(composition_compat::Component)]
#[component(portable, initialize = initialize, input_name = "ui.official_themes.inputs")]
pub struct OfficialThemes {
    #[inject]
    registry: ThemeRegistryClient,
}

async fn initialize(
    instance: OfficialThemes,
    context: CallContext,
) -> composition_compat::Result<CallEffect<OfficialThemes>> {
    for name in ["latte", "frappe", "macchiato", "legacy"] {
        let definition =
            theme(name).map_err(|error| composition_compat::Error::Script(error.to_string()))?;
        instance
            .registry
            .in_context(context.clone())
            .register(name.into(), definition)
            .await?;
    }
    Ok(CallEffect::read(instance))
}

#[composition_compat::component_interface(
    namespace = "ui",
    name = "theme_catalog",
    version = 1,
    portable
)]
impl OfficialThemes {
    /// 业务委托唯一主题实现，输入与输出保持固定名义契约。
    pub fn theme(&self, name: String) -> composition_compat::Result<magumu_agent::Result<Theme>> {
        Ok(theme(&name))
    }
}

#[derive(serde::Deserialize)]
struct Palette {
    version: String,
    #[serde(flatten)]
    flavors: BTreeMap<String, Flavor>,
}
#[derive(serde::Deserialize)]
struct Flavor {
    colors: BTreeMap<String, Swatch>,
}
#[derive(serde::Deserialize)]
struct Swatch {
    hex: String,
}

/// 读取固定官方 v1.8.0 主题；额外实现始终留在本模块。
pub fn theme(name: &str) -> magumu_agent::Result<Theme> {
    if name == "legacy" {
        return Ok(legacy::theme());
    }
    if name == "mocha" {
        return builtin_theme(name);
    }
    let palette: Palette = serde_json::from_str(include_str!("../resources/palette.json"))?;
    if palette.version != "1.8.0" {
        return Err(magumu_agent::Error::Configuration(
            "官方主题色表版本应为 1.8.0".into(),
        ));
    }
    let flavor = palette
        .flavors
        .get(name)
        .ok_or_else(|| magumu_agent::Error::Configuration(format!("未知官方主题：{name}")))?;
    let colors = flavor
        .colors
        .iter()
        .map(|(name, swatch)| (name.clone(), swatch.hex.clone()))
        .collect();
    Ok(theme_from_palette(colors))
}

#[cfg(feature = "module-abi")]
fn module() -> composition_native::sdk::Module {
    composition_native::sdk::Module::from_component::<OfficialThemes>()
}
#[cfg(feature = "module-abi")]
composition_native::export_module!(module);
