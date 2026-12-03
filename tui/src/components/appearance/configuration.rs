//! 严格应用配置到主题权威的字段绑定；不经过JSON或保留第二份运行状态。
use super::ThemeSettings;
use crate::configuration::theme::{
    ThemeAssignment, ThemeColorMode, ThemeConfig, ThemeEffect,
};
use crate::scene::highlight::{Assignment, ColorMode, Effect, Theme};

impl From<ThemeConfig> for ThemeSettings {
    fn from(config: ThemeConfig) -> Self {
        Self {
            theme: config.theme,
            overrides: Theme {
                palette: config.overrides.palette,
                groups: config
                    .overrides
                    .groups
                    .into_iter()
                    .map(|(name, assignment)| (name, assignment.into()))
                    .collect(),
            },
            color_mode: match config.color_mode {
                ThemeColorMode::Auto => ColorMode::Auto,
                ThemeColorMode::Truecolor => ColorMode::Truecolor,
                ThemeColorMode::Ansi256 => ColorMode::Ansi256,
                ThemeColorMode::Ansi16 => ColorMode::Ansi16,
                ThemeColorMode::Mono => ColorMode::Mono,
            },
        }
    }
}
impl From<ThemeAssignment> for Assignment {
    fn from(value: ThemeAssignment) -> Self {
        match value {
            ThemeAssignment::Link { group } => Self::Link { group },
            ThemeAssignment::Style {
                foreground,
                background,
                add,
                remove,
            } => Self::Style {
                foreground,
                background,
                add: add.into_iter().map(Into::into).collect(),
                remove: remove.into_iter().map(Into::into).collect(),
            },
        }
    }
}
impl From<ThemeEffect> for Effect {
    fn from(value: ThemeEffect) -> Self {
        match value {
            ThemeEffect::Bold => Self::Bold,
            ThemeEffect::Dim => Self::Dim,
            ThemeEffect::Italic => Self::Italic,
            ThemeEffect::Underline => Self::Underline,
            ThemeEffect::Reverse => Self::Reverse,
            ThemeEffect::Strike => Self::Strike,
        }
    }
}
