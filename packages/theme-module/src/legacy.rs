//! 旧扩展主题的数据与赋值，宿主仅保留最小 Mocha。
use magumu_tui::{
    components::theme_provider::{complete_theme, theme_style as style},
    scene::highlight::{Assignment, Effect, Theme},
};

pub(super) fn theme() -> Theme {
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
        ("sidebar.idle", "lightgreen"),
        ("sidebar.waiting", "#7bbfda"),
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
    surfaces(&mut theme);
    complete_theme(theme)
}

fn surfaces(theme: &mut Theme) {
    for (name, foreground, background, effects) in [
        ("ui.surface", "text", Some("background"), vec![]),
        ("sidebar.selected", "text", Some("#0b1113"), vec![]),
        ("buffer_tab.active", "#0b1113", Some("#7bbfda"), vec![]),
        ("buffer_tab.inactive", "text", Some("#0b1113"), vec![]),
        ("ui.backdrop", "text", Some("background"), vec![]),
        ("user.surface", "text", Some("user"), vec![]),
        ("tool.surface", "text", Some("tool"), vec![]),
        ("ui.title", "accent", None, vec![Effect::Bold]),
        ("ui.selected", "accent", Some("#223a38"), vec![Effect::Bold]),
        ("markdown.link", "accent", None, vec![Effect::Underline]),
        ("markdown.code", "#e3c380", Some("#1e282a"), vec![]),
    ] {
        theme
            .groups
            .insert(name.into(), style(Some(foreground), background, effects));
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
