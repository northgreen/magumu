//! 投影账本的排队、持久化后应用及恢复保护；不删除 Session/Journal 原文
use super::*;

/// 显式/rebuild恢复全部可见性；稳定来源和Journal原文保持不变。
pub(super) fn reset_projection(this: &mut RecoveryState) {
    this.materialized = None;
    this.operations.clear();
    this.compartments.clear();
    this.restored.clear();
    this.historian_generation += 1;
    this.revision += 1;
    this.stats = ProjectionStats {
        revision: this.revision,
        rebuild_reason: "explicit_rebuild".into(),
        ..Default::default()
    };
}

/// stamp 只排队；相同目标幂等，不能在这里宣称节省 token。
/// source 必须仍存在且内容未变，单独 Call 分部为 InvalidPage
/// revision 记录请求时上下文版本；返回操作 ID，不表示已经 Applied
pub(super) fn reduce(
    this: &mut RecoveryState,
    messages: &[Message],
    source: SourceRef,
    revision: u64,
) -> RecoveryResult<u64> {
    let index = this.locate(&source, messages)?;
    if matches!(source.part, SourcePart::Call { .. }) {
        return Err(RecoveryError::InvalidPage);
    }
    if let Some(operation) = existing_operation(this, &source) {
        return Ok(operation.id);
    }
    let operation = pending_operation(this.next_operation, source, revision)?;
    let id = operation.id;
    this.next_operation = id;
    this.operations.push(operation);
    this.stats.pending_tokens = this
        .stats
        .pending_tokens
        .saturating_add(mass(&messages[index]));
    Ok(id)
}

pub(super) fn existing_operation<'a>(
    state: &'a RecoveryState,
    source: &SourceRef,
) -> Option<&'a ProjectionOperation> {
    state.operations.iter().find(|op| {
        op.source.message == source.message
            && op.source.session == source.session
            && op.source.project == source.project
    })
}

pub(super) fn pending_operation(
    previous: u64,
    source: SourceRef,
    revision: u64,
) -> RecoveryResult<ProjectionOperation> {
    Ok(ProjectionOperation {
        id: previous
            .checked_add(1)
            .ok_or(RecoveryError::SourceChanged)?,
        source,
        requested_revision: revision,
        status: ProjectionStatus::Pending,
    })
}

/// 重建由 Coordinator 单写者执行。durable_messages 只能来自已确认快照。
/// 最新工具弧及刚展开证据无条件保护；token窗口保护旧用户正文同样适用。
pub(super) fn rebuild(
    this: &mut RecoveryState,
    messages: &[Message],
    durable_messages: usize,
    protection: &ProjectionProtection,
    permitted: bool,
    reason: &str,
) {
    let protected_messages = this.protected_messages(messages, protection);
    let mut stats = ProjectionStats {
        revision: this.revision,
        rebuild_reason: reason.into(),
        original_tokens: messages.iter().map(mass).sum(),
        protected_tokens: messages
            .iter()
            .enumerate()
            .filter(|(index, _)| protected_messages.contains(index))
            .map(|(_, message)| mass(message))
            .sum(),
        measured_input_tokens: this.stats.measured_input_tokens,
        input_budget_tokens: this.stats.input_budget_tokens,
        ..Default::default()
    };
    for index in 0..this.operations.len() {
        let source = this.operations[index].source.clone();
        let ordinal = match this.locate(&source, messages) {
            Ok(ordinal) => ordinal,
            Err(error) => {
                this.operations[index].status =
                    ProjectionStatus::Rejected { error };
                continue;
            }
        };
        let protected = protected_messages.contains(&ordinal)
            || ordinal >= durable_messages;
        if permitted
            && !protected
            && matches!(
                this.operations[index].status,
                ProjectionStatus::Pending
            )
        {
            this.revision += 1;
            this.operations[index].status = ProjectionStatus::Applied {
                revision: this.revision,
            };
        }
        match this.operations[index].status {
            ProjectionStatus::Applied { .. } => {
                stats.applied_tokens += mass(&messages[ordinal])
            }
            ProjectionStatus::Pending => {
                stats.pending_tokens += mass(&messages[ordinal])
            }
            ProjectionStatus::Rejected { .. } => {}
        }
    }
    stats.revision = this.revision;
    this.stats = stats;
}

/// 判断 message 稳定身份是否已 Applied 且未被恢复保护；不代表原文已删除
pub(super) fn hidden(this: &RecoveryState, message: u64) -> bool {
    !this.restored.contains(&message)
        && this.operations.iter().any(|operation| {
            operation.source.message == message
                && matches!(operation.status, ProjectionStatus::Applied { .. })
        })
}

/// 每次投影只建一次索引，避免大摘要覆盖范围使逐消息扫描变成平方复杂度。
pub(super) fn hidden_messages(
    this: &RecoveryState,
) -> std::collections::BTreeSet<u64> {
    let restored: std::collections::BTreeSet<_> =
        this.restored.iter().copied().collect();
    this.operations
        .iter()
        .filter(|operation| {
            matches!(operation.status, ProjectionStatus::Applied { .. })
                && !restored.contains(&operation.source.message)
        })
        .map(|operation| operation.source.message)
        .chain(this.deleted_sources.iter().copied())
        .collect()
}

/// 当前物化视图里完整可见的稳定消息ID；摘要和预算摘录不冒充全文。
/// 缓存只含来源坐标，不按正文或call_id反查；无物化时沿用回收账本。
pub(super) fn visible_message_ids(
    this: &RecoveryState,
) -> std::collections::BTreeSet<u64> {
    let hidden = this.hidden_messages();
    let complete = this.materialized.as_ref().map(|view| {
        view.entries
            .iter()
            .filter(|entry| entry.projected.is_none())
            .map(|entry| entry.ordinal)
            .collect::<std::collections::BTreeSet<_>>()
    });
    this.sources
        .iter()
        .filter(|entry| {
            !hidden.contains(&entry.reference.message)
                && this.materialized.as_ref().is_none_or(|view| {
                    entry.ordinal >= view.source_count
                        || complete.as_ref().unwrap().contains(&entry.ordinal)
                })
        })
        .map(|entry| entry.reference.message)
        .collect()
}

/// 原文恢复并不触发工具；标记保护在模型完整响应后才消费。
pub(super) fn restore(
    this: &mut RecoveryState,
    source: &SourceRef,
    messages: &[Message],
) -> RecoveryResult<()> {
    this.locate(source, messages)?;
    if !this.restored.contains(&source.message) {
        this.restored.push(source.message);
    }
    this.operations
        .retain(|operation| operation.source.message != source.message);
    this.revision += 1;
    Ok(())
}

/// 只替换正文，不删除调用/结果协议骨架，也不更改 Session 原文。
pub(super) fn project_message(
    this: &RecoveryState,
    index: usize,
    message: &Message,
    expose_source: bool,
    hidden: &std::collections::BTreeSet<u64>,
) -> Message {
    let Some(entry) = this.sources.get(index) else {
        return message.clone();
    };
    project_source(this, entry, message, expose_source, hidden)
}

/// 使用绝对来源直接投影，分页调用方无需构造稠密目录。
pub(crate) fn project_source(
    this: &RecoveryState,
    entry: &SourceEntry,
    message: &Message,
    expose_source: bool,
    hidden: &std::collections::BTreeSet<u64>,
) -> Message {
    let index = entry.ordinal;
    if !hidden.contains(&entry.reference.message) {
        if !expose_source {
            return message.clone();
        }
        let mut visible = message.clone();
        visible.content = format!(
            "[source session={} message={} ordinal={index}]\n{}",
            entry.reference.session, entry.reference.message, message.content,
        );
        return visible;
    }
    let mut projected = message.clone();
    // 退出投影的图片与opaque状态不能经隐藏字段绕过回收或墓碑
    projected.blocks.clear();
    projected.replay = None;
    if this.deleted_sources.contains(&entry.reference.message) {
        projected.content = "[来源已删除，不可恢复]".into();
        for call in &mut projected.calls {
            call.arguments = serde_json::json!({});
        }
        return projected;
    }
    projected.content = format!(
        "[原文退出投影；ctx_expand session={} message={}; ordinal={index}]",
        entry.reference.session, entry.reference.message,
    );
    projected
}

pub(super) fn mass(message: &Message) -> usize {
    // 与 DemoModel 的字节预算一致；统计为保守估算，供应商 usage 单独记录。
    message.content.len()
}

pub(super) fn protection_start(messages: &[Message], tokens: usize) -> usize {
    let mut remaining = tokens;
    let mut start = messages.len();
    for (index, message) in messages.iter().enumerate().rev() {
        start = index;
        remaining = remaining.saturating_sub(mass(message));
        if remaining == 0 {
            break;
        }
    }
    // 不以 call_id 查首个相似值；从最新连续结果回到它的调用者。
    if messages
        .last()
        .is_some_and(|message| message.role == "tool")
    {
        let owner = messages
            .iter()
            .rposition(|message| !message.calls.is_empty());
        if let Some(owner) = owner {
            start = start.min(owner);
        }
    }
    start
}
