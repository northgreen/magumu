//! 稳定来源、分页恢复与投影回收算法。
mod archive;
mod extension;
mod historian;
mod projection;
pub(crate) use projection::project_source;
mod protection;
mod summary_publication;
use crate::*;
pub use extension::RecoveryStateExt;
use std::collections::{BTreeMap, BTreeSet};
pub use summary_publication::SummaryPublication;
/// 原子登记会话追加的稳定来源，校验失败时保留原账本。
pub fn synchronize(session: &mut Session) -> RecoveryResult<()> {
    session.recovery.synchronize(session.id, &session.messages)
}

/// 为一批不可变原文账本登记新增消息，保留已签发的来源和坐标。
///
/// 所有会话的新增段均校验成功后，才更新各自的来源和高水位。
/// 调用者须保证既有原文未修改。核验旧前缀时使用 [`synchronize`]。
pub fn register_appended_sources<'a>(
    sessions: impl IntoIterator<Item = &'a mut Session>,
) -> RecoveryResult<()> {
    archive::append_tails(sessions)
}

fn message_digest(message: &Message) -> u64 {
    super::digest(std::slice::from_ref(message))
}
