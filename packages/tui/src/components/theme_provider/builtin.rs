//! 宿主最小 Frappe 与共用语义映射；完整扩展色表位于官方模块。
use super::theme_style as style;
use crate::scene::highlight::{Assignment, Effect, Theme};
use std::collections::BTreeMap;

/// 宿主内置名称；扩展选择范围由运行时注册表决定。
pub const BUILTINS: &[&str] = &["frappe"];

/// 读取宿主最小 Frappe；扩展名称须由模块注册。
pub fn builtin_theme(name: &str) -> magumu_session_api::Result<Theme> {
    if name != "frappe" {
        return Err(magumu_session_api::Error::Configuration(format!(
            "OfficialThemeModuleRequired：{name} 须通过 ui.theme_registry/v1 注册",
        )));
    }
    let palette = serde_json::from_str(include_str!(
        "../../../themes/catppuccin/frappe.json"
    ))?;
    Ok(theme_from_palette(palette))
}

/// 将拥有型色表绑定到同一套语义用途；扩展模块复用此映射，业务状态仍由扩展持有。
pub fn theme_from_palette(palette: BTreeMap<String, String>) -> Theme {
    let mut theme = Theme {
        palette,
        groups: BTreeMap::new(),
    };
    assign_colors(&mut theme);
    complete_theme(theme)
}

/// 给完整主题补齐兼容用途链接，保持配色数据与语义映射独立。
pub fn complete_theme(mut theme: Theme) -> Theme {
    aliases(&mut theme);
    theme
}

fn assign_colors(theme: &mut Theme) {
    for (name, color) in [
        ("ui.text", "text"),
        ("ui.muted", "overlay2"),
        ("ui.accent", "lavender"),
        ("diagnostic.error", "red"),
        ("diagnostic.warning", "yellow"),
        ("diagnostic.info", "blue"),
        ("diagnostic.success", "green"),
        ("diff.header", "blue"),
        ("diff.add", "green"),
        ("diff.delete", "red"),
        ("diff.context", "subtext0"),
        ("syntax.keyword", "mauve"),
        ("syntax.string", "green"),
        ("syntax.comment", "overlay2"),
        ("syntax.function", "blue"),
        ("syntax.type", "yellow"),
        ("syntax.number", "peach"),
        ("syntax.constant", "peach"),
        ("syntax.operator", "sky"),
        ("syntax.property", "blue"),
        ("syntax.variable", "text"),
        ("syntax.punctuation", "overlay2"),
        ("syntax.plain", "text"),
        ("ui.border.focused", "lavender"),
        ("ui.border.unfocused", "overlay0"),
        ("context.system", "mauve"),
        ("context.tools", "blue"),
        ("context.baseline", "green"),
        ("context.increment", "teal"),
        ("context.history", "sky"),
        ("context.current", "peach"),
        ("context.runtime", "yellow"),
        ("context.image", "pink"),
    ] {
        theme
            .groups
            .insert(name.into(), style(Some(color), None, vec![]));
    }
    assign_surfaces(theme);
}

fn assign_surfaces(theme: &mut Theme) {
    for (name, fg, bg, effects) in [
        ("ui.surface", "text", Some("base"), vec![]),
        ("sidebar.selected", "text", Some("crust"), vec![]),
        ("buffer_tab.active", "crust", Some("blue"), vec![]),
        ("buffer_tab.inactive", "text", Some("crust"), vec![]),
        ("command.surface", "text", Some("crust"), vec![]),
        ("command.input", "lavender", Some("mantle"), vec![]),
        ("execution.feedback", "blue", Some("base"), vec![]),
        // 栏位共用最深底色，以蓝色模式块建立清晰、固定的视觉锚点。
        ("ui.topbar", "subtext1", Some("crust"), vec![]),
        ("ui.statusbar", "text", Some("crust"), vec![]),
        ("ui.mode", "base", Some("blue"), vec![Effect::Bold]),
        ("ui.backdrop", "text", Some("base"), vec![]),
        ("user.surface", "text", Some("mantle"), vec![]),
        ("tool.surface", "text", Some("surface0"), vec![]),
        ("ui.title", "lavender", None, vec![Effect::Bold]),
        (
            "ui.selected.focused",
            "text",
            Some("surface2"),
            vec![Effect::Bold],
        ),
        (
            "ui.selected.unfocused",
            "subtext0",
            Some("surface0"),
            vec![],
        ),
        ("markdown.link", "blue", None, vec![Effect::Underline]),
        ("markdown.code", "peach", Some("mantle"), vec![]),
    ] {
        theme
            .groups
            .insert(name.into(), style(Some(fg), bg, effects));
    }
    for (name, effect) in [
        ("bold", Effect::Bold),
        ("dim", Effect::Dim),
        ("italic", Effect::Italic),
        ("underline", Effect::Underline),
        ("reverse", Effect::Reverse),
        ("strike", Effect::Strike),
    ] {
        theme
            .groups
            .insert(format!("text.{name}"), style(None, None, vec![effect]));
    }
}

fn aliases(theme: &mut Theme) {
    for (name, target) in [
        ("command.surface", "ui.surface"),
        ("command.input", "ui.accent"),
        ("execution.feedback", "ui.accent"),
        ("sidebar.idle", "diagnostic.success"),
        ("sidebar.waiting", "diagnostic.info"),
    ] {
        theme
            .groups
            .entry(name.into())
            .or_insert_with(|| Assignment::Link {
                group: target.into(),
            });
    }
    for (name, target) in [
        ("markdown.heading", "ui.title"),
        ("markdown.quote", "ui.muted"),
        ("markdown.rule", "ui.muted"),
        ("tool.title", "ui.title"),
        ("tool.error", "diagnostic.error"),
        ("tool.warning", "diagnostic.warning"),
        ("tool.success", "diagnostic.success"),
        ("tool.running", "diagnostic.info"),
        ("diagram.text", "ui.text"),
        ("diagram.source", "markdown.code"),
        ("diagram.border", "ui.border.unfocused"),
        ("diagram.edge", "ui.accent"),
        ("diagram.label", "ui.title"),
        ("diagram.surface", "ui.surface"),
        ("diagram.error", "diagnostic.error"),
    ] {
        theme.groups.insert(
            name.into(),
            Assignment::Link {
                group: target.into(),
            },
        );
    }
    theme
        .groups
        .entry("ui.selected".into())
        .or_insert_with(|| style(None, None, vec![]));
    // 旧主题保持原视觉，新增语义仍有完整赋值；不把遗留色表混进Catppuccin
    for (name, target) in [
        ("ui.selected.focused", "ui.selected"),
        ("ui.selected.unfocused", "ui.muted"),
        ("ui.border.focused", "ui.accent"),
        ("ui.border.unfocused", "ui.muted"),
        ("diagnostic.info", "ui.accent"),
        ("diagnostic.success", "ui.accent"),
        ("diff.delete", "diagnostic.error"),
        ("diff.context", "ui.text"),
    ] {
        theme
            .groups
            .entry(name.into())
            .or_insert_with(|| Assignment::Link {
                group: target.into(),
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catppuccin_bars_use_deep_surfaces_and_blue_mode_blocks() {
        let flavor = "frappe";
        let theme = builtin_theme(flavor).unwrap();
        for group in ["ui.topbar", "ui.statusbar"] {
            let foreground = if group == "ui.topbar" {
                "subtext1"
            } else {
                "text"
            };
            assert_eq!(
                theme.groups[group],
                style(Some(foreground), Some("crust"), vec![]),
                "{flavor}: {group}",
            );
        }
        assert_eq!(
            theme.groups["ui.mode"],
            style(Some("base"), Some("blue"), vec![Effect::Bold]),
            "{flavor}: mode",
        );
    }
}
