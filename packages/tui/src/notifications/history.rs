//! 通知历史独立于短时气泡，按插入顺序保留拥有型记录。
use super::Target;
use std::collections::VecDeque;

const CAPACITY: usize = 256;
const MAX_MESSAGE_BYTES: usize = 16 * 1024;
const TRUNCATED: &str = "\n[通知正文已截断]";

pub(super) fn clean(message: &str) -> String {
    let mut message = crate::render::safe(message);
    if message.len() <= MAX_MESSAGE_BYTES {
        return message;
    }
    let mut end = MAX_MESSAGE_BYTES - TRUNCATED.len();
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    message.truncate(end);
    message.push_str(TRUNCATED);
    message
}

/// 通知等级；调试消息仅保留于内存历史。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// 调试诊断，仅供消息列表读取。
    Debug,
    /// 普通提示。
    Info,
    /// 需要关注的提示。
    Warning,
    /// 操作或执行失败。
    Error,
}

/// 一条拥有型、终端安全的内存通知记录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    /// 当前 UI 生命周期内单调递增的身份。
    pub id: u64,
    /// 通知等级。
    pub level: Level,
    /// 终端安全正文，最多 16 KiB；超长正文以明确标记结尾。
    pub message: String,
    /// 可选的业务导航来源；历史保留已经结束的请求身份。
    pub target: Option<Target>,
}

#[derive(Default)]
pub(super) struct History {
    pub(super) messages: VecDeque<Notification>,
    pub(super) revision: u64,
    next_id: u64,
}

impl History {
    pub(super) fn next_id(&self) -> u64 {
        self.next_id
            .checked_add(1)
            .expect("notification ID exhausted")
    }

    pub(super) fn push(
        &mut self,
        level: Level,
        message: String,
        target: Option<Target>,
    ) -> u64 {
        let id = self.next_id();
        self.next_id = id;
        if self.messages.len() == CAPACITY {
            self.messages.pop_front();
        }
        self.messages.push_back(Notification {
            id,
            level,
            message,
            target,
        });
        self.revision = self.revision.wrapping_add(1);
        id
    }

    pub(super) fn update(
        &mut self,
        id: u64,
        level: Level,
        message: &str,
    ) -> bool {
        let Some(record) = self.messages.iter_mut().find(|m| m.id == id) else {
            return false;
        };
        if record.level == level && record.message == message {
            return true;
        }
        record.level = level;
        record.message = message.to_owned();
        self.revision = self.revision.wrapping_add(1);
        true
    }
}
