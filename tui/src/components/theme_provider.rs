//! 独立配色实现；内容组件只引用组名，不从这个模块导入颜色常量
use composition_compat::{Contract, ExportObject, GuestContext, Result, component_interface};
use composition_host::Application;
mod builtin;
pub use builtin::{BUILTINS, builtin_theme};
/// 仅支持全量快照的来源接口
pub const INTERFACE: &str = "ui.theme_provider/v2";
/// 支持轻量revision检查的来源接口
pub const REVISIONED: &str = "ui.theme_provider/v3";

#[derive(Clone, Debug, composition_compat::ComponentValue)]
#[component_value(name = "ui.theme.provider_snapshot", version = 3)]
/// 同一次原子读取的来源版本和完整主题
pub struct ProviderSnapshot {
    /// 来源自身版本，变更整份主题时推进
    pub revision: u64,
    /// 未应用用户覆盖的主题定义
    pub theme: crate::scene::highlight::Theme,
}

/// 可变provider在自身单写者上下文更新整份快照，并递增revision
#[derive(composition_host::Component)]
pub struct RevisionedThemeProvider {
    /// 同LocalSet单写者更新的整份快照，不能跨线程借用
    #[input]
    pub source: std::rc::Rc<std::cell::RefCell<ProviderSnapshot>>,
}
#[component_interface(namespace = "ui", name = "theme_provider", version = 3)]
impl RevisionedThemeProvider {
    /// 轻量读取来源版本，不克隆主题
    pub fn revision(&self) -> Result<u64> {
        Ok(self.source.borrow().revision)
    }
    /// 在一次同步借用内克隆版本和定义，防止混合两代来源
    pub fn snapshot(&self) -> Result<ProviderSnapshot> {
        Ok(self.source.borrow().clone())
    }
}
/// 返回v3来源契约
pub fn revisioned_contract() -> Contract {
    RevisionedThemeProvider::contract()
}
#[cfg(test)]
mod contract_tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn generated_theme_provider_keeps_previous_wire_contract() {
        let mut previous = Contract {
            interface: InterfaceId {
                namespace: "ui".into(),
                name: "theme_provider".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "snapshot".into(),
                Method {
                    arguments: vec![],
                    output: Shape::String,
                },
            )]),
        };
        use composition_compat::ComponentValue;
        previous.interface.major = 2;
        previous.methods.get_mut("snapshot").unwrap().output =
            crate::scene::highlight::Theme::shape(&mut previous.types);
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
#[derive(composition_host::Component)]
struct ThemeProvider {
    #[input]
    source: crate::scene::highlight::Theme,
}
#[component_interface(namespace = "ui", name = "theme_provider", version = 2)]
impl ThemeProvider {
    pub fn snapshot(&self) -> Result<crate::scene::highlight::Theme> {
        Ok(self.source.clone())
    }
}
/// 返回v2全量来源契约
pub fn contract() -> Contract {
    ThemeProvider::contract()
}
/// 默认配色也是独立core提供者；外部实现可按相同契约替换，不持有theme_control
pub(super) async fn install_default(
    application: &Application,
    parent: &GuestContext,
) -> Result<()> {
    let source = default_theme();
    application
        .install_in::<ThemeProvider>(parent, ThemeProviderInputs { source })
        .await?;
    Ok(())
}

pub(crate) fn default_theme() -> crate::scene::highlight::Theme {
    builtin_theme("mocha").expect("内置官方色表必须有效")
}

fn legacy_theme() -> crate::scene::highlight::Theme {
    use crate::scene::highlight::{Assignment, Effect, Theme};
    let mut theme = Theme::default();
    for (name, color) in [
        ("text", "#dadfd8"),
        ("background", "#11191c"),
        ("accent", "#76d7b4"),
        ("muted", "#849591"),
        ("user", "#1c2c31"),
        ("tool", "#1b2224"),
        ("error", "#f08080"),
        ("warning", "#e5b567"),
    ] {
        theme.palette.insert(name.into(), color.into());
    }
    let groups = &mut theme.groups;
    for (name, foreground) in [
        ("ui.text", "text"),
        ("ui.muted", "muted"),
        ("ui.backdrop", "muted"),
        ("diagnostic.error", "error"),
        ("diagnostic.warning", "warning"),
        ("ui.accent", "accent"),
        ("diff.header", "cyan"),
        ("diff.add", "lightgreen"),
        ("syntax.keyword", "#c6a0de"),
        ("syntax.string", "#a5cb92"),
        ("syntax.comment", "muted"),
        ("syntax.function", "#7bbfda"),
        ("syntax.type", "#e3c380"),
        ("syntax.number", "#e1a578"),
        ("syntax.constant", "#e1a578"),
        ("syntax.operator", "text"),
        ("syntax.property", "accent"),
        ("syntax.variable", "text"),
        ("syntax.punctuation", "text"),
        ("syntax.plain", "#c1c79b"),
    ] {
        groups.insert(name.into(), style(Some(foreground), None, vec![]));
    }
    for (name, target) in [
        ("markdown.heading", "ui.title"),
        ("tool.title", "ui.title"),
        ("tool.error", "diagnostic.error"),
    ] {
        groups.insert(
            name.into(),
            Assignment::Link {
                group: target.into(),
            },
        );
    }
    for (name, foreground, background, effects) in [
        ("ui.surface", "text", Some("background"), vec![]),
        ("user.surface", "text", Some("user"), vec![]),
        ("tool.surface", "text", Some("tool"), vec![]),
        ("ui.title", "accent", None, vec![Effect::Bold]),
        ("ui.selected", "accent", Some("#223a38"), vec![Effect::Bold]),
        ("markdown.link", "accent", None, vec![Effect::Underline]),
        ("markdown.code", "#e3c380", Some("#1e282a"), vec![]),
    ] {
        groups.insert(name.into(), style(Some(foreground), background, effects));
    }
    for (name, effect) in [
        ("bold", Effect::Bold),
        ("dim", Effect::Dim),
        ("italic", Effect::Italic),
        ("underline", Effect::Underline),
        ("reverse", Effect::Reverse),
        ("strike", Effect::Strike),
    ] {
        groups.insert(format!("text.{name}"), style(None, None, vec![effect]));
    }
    theme
}

fn style(
    foreground: Option<&str>,
    background: Option<&str>,
    add: Vec<crate::scene::highlight::Effect>,
) -> crate::scene::highlight::Assignment {
    crate::scene::highlight::Assignment::Style {
        foreground: foreground.map(str::to_owned),
        background: background.map(str::to_owned),
        add,
        remove: vec![],
    }
}

const LEGACY_COLORS: &[&str] = &[
    "reset",
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "gray",
    "darkgray",
    "lightred",
    "lightgreen",
    "lightyellow",
    "lightblue",
    "lightmagenta",
    "lightcyan",
    "white",
];
/// 仅宿主原生旧适配使用；转换为用途组，不发布可被内容引用的颜色命名组
pub fn host_legacy_style(
    color: ratatui::style::Color,
    background: bool,
) -> magumu_agent::Result<crate::scene::text::Style> {
    if !background && color == ratatui::style::Color::Rgb(118, 215, 180) {
        return Ok(crate::scene::text::Style::group("ui.accent"));
    }
    let name = color.to_string().to_lowercase();
    if !LEGACY_COLORS.contains(&name.as_str()) {
        return Err(magumu_agent::Error::InvalidOutput(
            "Document绝对RGB/Indexed颜色不受支持，请使用groups与独立主题".into(),
        ));
    }
    let group = if background {
        "tool.surface"
    } else {
        match name.as_str() {
            "red" | "lightred" => "diagnostic.error",
            "green" | "lightgreen" => "diagnostic.success",
            "yellow" | "lightyellow" => "diagnostic.warning",
            "blue" | "lightblue" | "cyan" | "lightcyan" => "diagnostic.info",
            "magenta" | "lightmagenta" => "ui.accent",
            "darkgray" | "gray" => "ui.muted",
            _ => "ui.text",
        }
    };
    Ok(crate::scene::text::Style::group(group))
}
