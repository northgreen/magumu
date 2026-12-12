//! 稳定来源、分页恢复与投影回收算法。
mod archive;
mod extension;
mod historian;
mod projection;
pub(crate) use projection::project_source;
mod protection;
use crate::*;
pub use extension::RecoveryStateExt;
use std::collections::{BTreeMap, BTreeSet};
/// 原子登记会话追加的稳定来源，校验失败时保留原账本。
pub fn synchronize(session: &mut Session) -> RecoveryResult<()> {
    session.recovery.synchronize(session.id, &session.messages)
}

fn message_digest(message: &Message) -> u64 {
    super::digest(std::slice::from_ref(message))
}
