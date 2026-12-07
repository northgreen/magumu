//! 受管通知入口；公开请求只含等级和文本，业务导航由宿主掌握。
use crate::{Ui, notifications::Level};
use composition_compat::{ComponentValue, Result, component_interface};
use std::{cell::RefCell, rc::Rc};
use tokio::sync::watch;

/// 公开通知协议的穷尽等级。
#[derive(Clone, Copy, Debug, PartialEq, Eq, ComponentValue)]
#[component_value(name = "ui.notify.level", version = 1)]
pub enum NotifyLevel {
    /// 仅加入消息列表的调试记录。
    Debug,
    /// 普通提示。
    Info,
    /// 需要关注的提示。
    Warning,
    /// 操作失败。
    Error,
}
impl From<NotifyLevel> for Level {
    fn from(level: NotifyLevel) -> Self {
        match level {
            NotifyLevel::Debug => Self::Debug,
            NotifyLevel::Info => Self::Info,
            NotifyLevel::Warning => Self::Warning,
            NotifyLevel::Error => Self::Error,
        }
    }
}

/// 扩展提交的拥有型通知数据。
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "ui.notify.request", version = 1)]
pub struct NotificationRequest {
    /// 强类型通知等级；未知分支由合同解码拒绝。
    pub level: NotifyLevel,
    /// 原始正文，统一通知入口负责终端安全清理。
    pub text: String,
}

/// 与Desktop共享受管所有者及授权门面的通知能力。
pub struct Notify {
    state: Rc<RefCell<Ui>>,
    changes: watch::Sender<u64>,
}
impl Notify {
    pub(super) fn new(
        state: Rc<RefCell<Ui>>,
        changes: watch::Sender<u64>,
    ) -> Self {
        Self { state, changes }
    }
}
#[component_interface(namespace = "ui", name = "notify", version = 1)]
impl Notify {
    /// 同步发布纯文本通知，释放Ui借用后唤醒画面更新。
    pub fn notify(&self, request: NotificationRequest) -> Result<()> {
        self.state
            .borrow_mut()
            .notify(request.level.into(), request.text);
        super::desktop::touch(&self.changes);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
