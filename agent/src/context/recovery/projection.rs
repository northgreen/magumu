use super::*;

impl RecoveryState {
    /// 显式/rebuild恢复全部可见性；稳定来源和Journal原文保持不变。
    pub fn reset_projection(&mut self) {
        self.operations.clear();
        self.compartments.clear();
        self.restored.clear();
        self.historian_generation += 1;
        self.revision += 1;
        self.stats = ProjectionStats {
            revision: self.revision,
            rebuild_reason: "explicit_rebuild".into(),
            ..Default::default()
        };
    }

    /// stamp 只排队；相同目标幂等，不能在这里宣称节省 token。
    pub fn reduce(
        &mut self,
        messages: &[Message],
        source: SourceRef,
        revision: u64,
    ) -> RecoveryResult<u64> {
        self.locate(&source, messages)?;
        if matches!(source.part, SourcePart::Call { .. }) {
            return Err(RecoveryError::InvalidPage);
        }
        if let Some(operation) = self.operations.iter().find(|op| {
            op.source.message == source.message
                && op.source.session == source.session
                && op.source.project == source.project
        }) {
            return Ok(operation.id);
        }
        let id = self
            .next_operation
            .checked_add(1)
            .ok_or(RecoveryError::SourceChanged)?;
        self.next_operation = id;
        self.operations.push(ProjectionOperation {
            id,
            source,
            requested_revision: revision,
            status: ProjectionStatus::Pending,
        });
        let index = self.locate(&self.operations.last().unwrap().source, messages)?;
        self.stats.pending_tokens = self
            .stats
            .pending_tokens
            .saturating_add(mass(&messages[index]));
        Ok(id)
    }

    /// 重建由 Coordinator 单写者执行。durable_messages 只能来自已确认快照。
    /// 最新工具弧及刚展开证据无条件保护；token窗口保护旧用户正文同样适用。
    pub fn rebuild(
        &mut self,
        messages: &[Message],
        durable_messages: usize,
        protected_tokens: usize,
        permitted: bool,
        reason: &str,
    ) {
        let protected_start = protection_start(messages, protected_tokens);
        let mut stats = ProjectionStats {
            revision: self.revision,
            rebuild_reason: reason.into(),
            original_tokens: messages.iter().map(mass).sum(),
            protected_tokens: messages
                .iter()
                .enumerate()
                .filter(|(index, message)| {
                    *index >= protected_start
                        || message.role == "system"
                        || self
                            .sources
                            .get(*index)
                            .is_some_and(|entry| self.restored.contains(&entry.reference.message))
                })
                .map(|(_, message)| mass(message))
                .sum(),
            measured_input_tokens: self.stats.measured_input_tokens,
            input_budget_tokens: self.stats.input_budget_tokens,
            ..Default::default()
        };
        for index in 0..self.operations.len() {
            let source = self.operations[index].source.clone();
            let ordinal = match self.locate(&source, messages) {
                Ok(ordinal) => ordinal,
                Err(error) => {
                    self.operations[index].status = ProjectionStatus::Rejected { error };
                    continue;
                }
            };
            let protected = ordinal >= protected_start
                || ordinal >= durable_messages
                || self.restored.contains(&source.message)
                || messages[ordinal].role == "system";
            if permitted
                && !protected
                && matches!(self.operations[index].status, ProjectionStatus::Pending)
            {
                self.revision += 1;
                self.operations[index].status = ProjectionStatus::Applied {
                    revision: self.revision,
                };
            }
            match self.operations[index].status {
                ProjectionStatus::Applied { .. } => {
                    stats.applied_tokens += mass(&messages[ordinal])
                }
                ProjectionStatus::Pending => stats.pending_tokens += mass(&messages[ordinal]),
                ProjectionStatus::Rejected { .. } => {}
            }
        }
        stats.revision = self.revision;
        self.stats = stats;
    }

    pub fn hidden(&self, message: u64) -> bool {
        !self.restored.contains(&message)
            && self.operations.iter().any(|operation| {
                operation.source.message == message
                    && matches!(operation.status, ProjectionStatus::Applied { .. })
            })
    }

    /// 每次投影只建一次索引，避免大摘要覆盖范围使逐消息扫描变成平方复杂度。
    pub(crate) fn hidden_messages(&self) -> std::collections::BTreeSet<u64> {
        let restored: std::collections::BTreeSet<_> = self.restored.iter().copied().collect();
        self.operations
            .iter()
            .filter(|operation| {
                matches!(operation.status, ProjectionStatus::Applied { .. })
                    && !restored.contains(&operation.source.message)
            })
            .map(|operation| operation.source.message)
            .chain(self.deleted_sources.iter().copied())
            .collect()
    }

    /// 原文恢复并不触发工具；标记保护在模型完整响应后才消费。
    pub fn restore(&mut self, source: &SourceRef, messages: &[Message]) -> RecoveryResult<()> {
        self.locate(source, messages)?;
        if !self.restored.contains(&source.message) {
            self.restored.push(source.message);
        }
        self.operations
            .retain(|operation| operation.source.message != source.message);
        self.revision += 1;
        Ok(())
    }

    /// 只替换正文，不删除调用/结果协议骨架，也不更改 Session 原文。
    pub(crate) fn project_message(
        &self,
        index: usize,
        message: &Message,
        expose_source: bool,
        hidden: &std::collections::BTreeSet<u64>,
    ) -> Message {
        let Some(entry) = self.sources.get(index) else {
            return message.clone();
        };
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
        if self.deleted_sources.contains(&entry.reference.message) {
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
}

fn mass(message: &Message) -> usize {
    // 与 DemoModel 的字节预算一致，统计明确是保守估算而非供应商 usage。
    message.content.len()
}

fn protection_start(messages: &[Message], tokens: usize) -> usize {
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
