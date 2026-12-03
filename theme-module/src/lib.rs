//! 官方外置主题定义，激活时注册到宿主内置主题系统
#![deny(missing_docs)]
mod legacy;
use composition_compat::portable::{CallContext, CallEffect};
use magumu_tui::components::theme_registry::{
    ThemeDefinition, ThemeRegistryClient,
};
use magumu_tui::{
    components::theme_provider::{builtin_theme, theme_from_palette},
    scene::highlight::Theme,
};
use std::collections::BTreeMap;

/// 官方主题定义组件，注册回执由宿主随组件退役回收
#[derive(composition_compat::Component)]
#[component(
    portable,
    initialize = initialize,
    input_name = "ui.official_themes.inputs"
)]
pub struct OfficialThemes {
    #[inject]
    registry: ThemeRegistryClient,
}

async fn initialize(
    instance: OfficialThemes,
    context: CallContext,
) -> composition_compat::Result<CallEffect<OfficialThemes>> {
    // 在调用前生成全部定义；注册失败时宿主回收先前调用的回执
    for definition in definitions()? {
        instance
            .registry
            .in_context(context.clone())
            .register(definition.name, definition.theme)
            .await?;
    }
    Ok(CallEffect::read(instance))
}

#[composition_compat::component_interface(
    namespace = "ui",
    name = "theme_definitions",
    version = 1,
    portable
)]
impl OfficialThemes {
    /// 返回模块持有的完整主题定义
    pub fn themes(&self) -> composition_compat::Result<Vec<ThemeDefinition>> {
        definitions()
    }
}

fn definitions() -> composition_compat::Result<Vec<ThemeDefinition>> {
    ["latte", "mocha", "macchiato", "legacy"]
        .into_iter()
        .map(|name| {
            let theme = theme(name).map_err(|error| {
                composition_compat::Error::Script(error.to_string())
            })?;
            Ok(ThemeDefinition {
                name: name.into(),
                theme,
            })
        })
        .collect()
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

/// 读取官方 v1.8.0 主题；frappe 由宿主内置定义提供
pub fn theme(name: &str) -> magumu_orchestration::Result<Theme> {
    if name == "legacy" {
        return Ok(legacy::theme());
    }
    if name == "frappe" {
        return builtin_theme(name);
    }
    let palette: Palette =
        serde_json::from_str(include_str!("../resources/palette.json"))?;
    if palette.version != "1.8.0" {
        return Err(magumu_orchestration::Error::Configuration(
            "官方主题色表版本应为 1.8.0".into(),
        ));
    }
    let flavor = palette.flavors.get(name).ok_or_else(|| {
        magumu_orchestration::Error::Configuration(format!(
            "未知官方主题：{name}"
        ))
    })?;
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
