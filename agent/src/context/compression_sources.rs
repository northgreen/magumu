//! 生成前选择可授权的连续原文后缀，删除边界不能拆开工具调用与结果。
use crate::{RecoveryError, RecoveryResult, Session};
use std::{collections::BTreeSet, ops::Range};

/// 保留最后一个含墓碑的完整工具组之后的闭合范围。
/// 不拼接不连续来源，也不把删除占位符当作可发布的原文摘要来源。
pub(super) fn available_range(
    session: &Session,
    end: usize,
) -> RecoveryResult<Range<usize>> {
    if end > session.messages.len() {
        return Err(RecoveryError::InvalidSummary);
    }
    let mut start = 0;
    let mut open = BTreeSet::new();
    let mut deleted_group = false;
    for (ordinal, message) in session.messages[..end].iter().enumerate() {
        if !session.recovery.deleted_sources.is_empty() {
            let source = session
                .recovery
                .sources
                .get(ordinal)
                .ok_or(RecoveryError::MissingSource)?;
            deleted_group |= session
                .recovery
                .deleted_sources
                .contains(&source.reference.message);
        }
        for call in &message.calls {
            if !open.insert(call.id.as_str()) {
                return Err(RecoveryError::InvalidSummary);
            }
        }
        if let Some(id) = &message.call_id
            && !open.remove(id.as_str())
        {
            return Err(RecoveryError::InvalidSummary);
        }
        if open.is_empty() && deleted_group {
            start = ordinal + 1;
            deleted_group = false;
        }
    }
    if !open.is_empty() {
        return Err(RecoveryError::InvalidSummary);
    }
    Ok(start..end)
}
