//! 独立配色实现；内容组件只引用组名，不从这个模块导入颜色常量
use composition_compat::{Contract, ExportObject, GuestContext, Result, component_interface};
use composition_host::Application;
pub const INTERFACE: &str = "ui.theme_provider/v2";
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
    for name in LEGACY_COLORS {
        groups.insert(format!("legacy.fg.{name}"), style(Some(name), None, vec![]));
        groups.insert(format!("legacy.bg.{name}"), style(None, Some(name), vec![]));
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
/// 旧Document只保留终端命名色输入；任意RGB/Indexed不能进入节点，须由独立主题声明
pub(crate) fn legacy_color(
    color: ratatui::style::Color,
    background: bool,
) -> next_agent::Result<crate::scene::text::Style> {
    if !background && color == ratatui::style::Color::Rgb(118, 215, 180) {
        return Ok(crate::scene::text::Style::group("ui.accent"));
    }
    let name = color.to_string().to_lowercase();
    if !LEGACY_COLORS.contains(&name.as_str()) {
        return Err(next_agent::Error::InvalidOutput(
            "Document绝对RGB/Indexed颜色不受支持，请使用groups与独立主题".into(),
        ));
    }
    let channel = if background { "bg" } else { "fg" };
    Ok(crate::scene::text::Style::group(format!(
        "legacy.{channel}.{name}"
    )))
}
