//! 独立配色实现；内容组件只引用组名，不从这个模块导入颜色常量
use composition_compat::{Contract, ExportObject, GuestContext, Result, component_interface};
use composition_host::Application;
pub const INTERFACE: &str = "ui.theme_provider/v1";
#[cfg(test)]
mod contract_tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn generated_theme_provider_keeps_previous_wire_contract() {
        let previous = Contract {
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
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
struct ThemeProvider {
    source: String,
}
#[component_interface(namespace = "ui", name = "theme_provider", version = 1)]
impl ThemeProvider {
    pub fn snapshot(&self) -> Result<String> {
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
    let source = serde_json::to_string(&default_theme())
        .map_err(|error| composition_compat::Error::Script(error.to_string()))?;
    application
        .provide_in(parent, contract(), vec![], move |owner, executor| {
            let source = source.clone();
            Box::pin(
                async move { std::rc::Rc::new(ThemeProvider { source }).export(&executor, owner) },
            )
        })
        .await?;
    Ok(())
}

pub(crate) fn default_theme() -> crate::scene::highlight::Theme {
    let mut data = serde_json::json!({
        "palette":{"text":"#dadfd8","background":"#11191c","accent":"#76d7b4","muted":"#849591","user":"#1c2c31","tool":"#1b2224","error":"#f08080","warning":"#e5b567"},
        "groups":{
            "ui.text":{"kind":"style","foreground":"text"},
            "ui.surface":{"kind":"style","foreground":"text","background":"background"},
            "ui.title":{"kind":"style","foreground":"accent","add":["bold"]},
            "ui.muted":{"kind":"style","foreground":"muted"},
            "user.surface":{"kind":"style","foreground":"text","background":"user"},
            "tool.surface":{"kind":"style","foreground":"text","background":"tool"},
            "tool.title":{"kind":"link","group":"ui.title"},
            "tool.error":{"kind":"link","group":"diagnostic.error"},
            "diagnostic.error":{"kind":"style","foreground":"error"},
            "diagnostic.warning":{"kind":"style","foreground":"warning"}
        }
    });
    let groups = data["groups"].as_object_mut().expect("默认主题组");
    for (name, foreground) in [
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
        groups.insert(
            name.into(),
            serde_json::json!({"kind":"style","foreground":foreground}),
        );
    }
    groups.insert(
        "markdown.heading".into(),
        serde_json::json!({"kind":"link","group":"ui.title"}),
    );
    groups.insert("ui.selected".into(), serde_json::json!({"kind":"style","foreground":"accent","background":"#223a38","add":["bold"]}));
    groups.insert(
        "markdown.link".into(),
        serde_json::json!({"kind":"style","foreground":"accent","add":["underline"]}),
    );
    groups.insert(
        "markdown.code".into(),
        serde_json::json!({"kind":"style","foreground":"#e3c380","background":"#1e282a"}),
    );
    for effect in ["bold", "dim", "italic", "underline", "reverse", "strike"] {
        groups.insert(
            format!("text.{effect}"),
            serde_json::json!({"kind":"style","add":[effect]}),
        );
    }
    for name in LEGACY_COLORS {
        groups.insert(
            format!("legacy.fg.{name}"),
            serde_json::json!({"kind":"style","foreground":name}),
        );
        groups.insert(
            format!("legacy.bg.{name}"),
            serde_json::json!({"kind":"style","background":name}),
        );
    }
    serde_json::from_value(data).expect("默认主题协议")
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
