//! 生成前选择连续原文后缀，墓碑按完整原文工具组截断。
use super::interrupted_calls::closed_groups;
use crate::{RecoveryError, RecoveryResult, Session};
use std::ops::Range;

/// 保留最后一个含墓碑的完整工具组之后的闭合范围。
pub(super) fn available_range(
    session: &Session,
    end: usize,
) -> RecoveryResult<Range<usize>> {
    let groups = closed_groups(&session.messages)?;
    if end > session.messages.len()
        || (end != 0 && !groups.iter().any(|group| group.end == end))
    {
        return Err(RecoveryError::InvalidSummary);
    }
    let mut start = 0;
    for group in groups.into_iter().take_while(|group| group.end <= end) {
        if session.recovery.deleted_sources.is_empty() {
            continue;
        }
        let sources = session
            .recovery
            .sources
            .get(group.clone())
            .ok_or(RecoveryError::MissingSource)?;
        if sources.iter().any(|source| {
            session
                .recovery
                .deleted_sources
                .contains(&source.reference.message)
        }) {
            start = group.end;
        }
    }
    Ok(start..end)
}
