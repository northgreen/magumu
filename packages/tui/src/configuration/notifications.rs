//! 桌面通知策略的唯一配置声明。
use serde::{Deserialize, Serialize};

/// 操作系统通知的投递时机；界面气泡和消息历史独立保留。
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum DesktopNotificationPolicy {
    /// 始终投递，保持既有行为。
    #[default]
    Always,
    /// 关闭操作系统通知。
    Never,
    /// 仅在应用终端失去焦点时投递。
    Unfocused,
}
impl DesktopNotificationPolicy {
    pub(crate) fn allows(self, focused: bool) -> bool {
        match self {
            Self::Always => true,
            Self::Never => false,
            Self::Unfocused => !focused,
        }
    }
}

/// TUI 通知设置，修改后重启生效。
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
)]
#[serde(default, deny_unknown_fields)]
pub struct NotificationSettings {
    /// 操作系统通知模式，默认 always；仅控制系统投递。
    #[schemars(default)]
    pub desktop: DesktopNotificationPolicy,
}
