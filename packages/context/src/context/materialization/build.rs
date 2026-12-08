//! 原子生成新基线；公共预算算法输出原文坐标，不能通过文本匹配猜来源。
use super::*;

pub(super) struct Inputs<'a> {
    pub session: &'a Session,
    pub system: &'a str,
    pub live: &'a str,
    pub tools: &'a [ToolSpec],
    pub model: &'a dyn Model,
    pub model_name: &'a str,
    pub now: u64,
}
impl AlgorithmBuilder {
    pub(super) fn fold(
        &self,
        input: &Inputs<'_>,
        reason: MaterializationReason,
    ) -> Result<MaterializedProjection> {
        let initial = self.fold_candidate(input, reason, 0)?;
        if initial.tokens <= self.budget()? {
            return Ok(initial);
        }
        // 只按实际超额给骨架让出预算，不能固定多扣token而提前改写历史。
        let reserve = initial
            .tokens
            .saturating_sub(self.budget()?)
            .saturating_add(128);
        let adjusted = self.fold_candidate(input, reason, reserve)?;
        if adjusted.tokens > self.budget()? {
            return Err(Error::ContextBudgetExceeded);
        }
        Ok(adjusted)
    }
    fn fold_candidate(
        &self,
        input: &Inputs<'_>,
        reason: MaterializationReason,
        reserve: usize,
    ) -> Result<MaterializedProjection> {
        let builder = AlgorithmBuilder {
            margin: self.margin.saturating_add(reserve),
            ..self.clone()
        };
        let (projected, _, indices) = builder.build_indexed(
            input.session,
            input.system,
            input.live,
            input.tools,
            input.model,
        )?;
        let derived = derived_history(&projected, &indices);
        let m0 = format!("<session-history>\n{derived}\n</session-history>");
        let entries =
            freeze_entries(input.session, input.tools, &projected, &indices);
        let history = projected
            .iter()
            .zip(&indices)
            .filter_map(|(message, index)| index.map(|_| message.clone()))
            .collect();
        let previous_epoch =
            input.session.recovery.materialized.as_ref().map_or(
                input.session.recovery.materialization_epoch,
                |cached| cached.epoch,
            );
        let epoch = previous_epoch
            .checked_add(1)
            .ok_or_else(|| Error::Protocol("上下文物化代次耗尽".into()))?;
        let mut materialization = ContextMaterialization {
            format_version: FORMAT_VERSION,
            system: projected[0].clone(),
            epoch,
            model: input.model_name.into(),
            project: input.session.recovery.project.id.clone(),
            system_digest: fingerprint(&input.system)?,
            tools_digest: tools_digest(input.tools)?,
            selection_digest: fingerprint(
                &input.session.recovery.tool_selection,
            )?,
            budget: self.budget()?,
            source_count: input.session.messages.len(),
            source_digest: sources_digest(
                input.session,
                input.session.messages.len(),
            )?,
            visibility_digest: visibility_digest(input.session)?,
            summaries_digest: summaries_digest(input.session)?,
            summaries_count: input.session.summaries.len(),
            compartments_count: input.session.recovery.compartments.len(),
            baseline_summaries_count: input.session.summaries.len(),
            baseline_compartments_count: input
                .session
                .recovery
                .compartments
                .len(),
            m0,
            m1: HISTORY_SINCE_EMPTY.into(),
            entries,
            runtime: Vec::new(),
            last_used_ms: input.now,
            folded_tokens: 0,
            reason,
        };
        let messages = assemble(&mut materialization, history, input.live)?;
        let tokens = count_tokens(&messages, input.tools, input.model)?;
        materialization.folded_tokens = tokens;
        Ok(MaterializedProjection {
            messages,
            tokens,
            materialization,
        })
    }
}

pub(super) fn derived_history(
    messages: &[Message],
    indices: &[Option<usize>],
) -> String {
    messages
        .iter()
        .zip(indices)
        .skip(2)
        .filter(|(_, index)| index.is_none())
        .map(|(message, _)| message.content.as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
}
pub(super) fn freeze_entries(
    session: &Session,
    tools: &[ToolSpec],
    messages: &[Message],
    indices: &[Option<usize>],
) -> Vec<FrozenProjectionEntry> {
    let hidden = session.recovery.hidden_messages();
    let expose = expose_sources(tools);
    messages
        .iter()
        .zip(indices)
        .filter_map(|(message, index)| {
            let ordinal = (*index)?;
            let current = projected_source(session, ordinal, expose, &hidden);
            // 只有投影确实不同才冻结副本；完整元数据比较也防止丢失调用配对。
            let changed = message != &current;
            Some(FrozenProjectionEntry {
                ordinal,
                projected: changed.then(|| message.clone()),
            })
        })
        .collect()
}
pub(super) fn assemble(
    cached: &mut ContextMaterialization,
    history: Vec<Message>,
    live: &str,
) -> Result<Vec<Message>> {
    let mut messages = Vec::with_capacity(history.len().saturating_add(4));
    messages.push(cached.system.clone());
    messages.push(Message::text("user", &cached.m0));
    messages.push(Message::text("user", &cached.m1));
    messages.extend(history);
    super::super::interrupted_calls::complete(&mut messages);
    // 已发送记录占据原位置；普通工具回执只追加原文尾部。
    for entry in &cached.runtime {
        if entry.position < 3 || entry.position > messages.len() {
            return Err(Error::Protocol("运行状态记录位置失配".into()));
        }
        messages
            .insert(entry.position, runtime_context_message(&entry.content));
    }
    if cached
        .runtime
        .last()
        .is_none_or(|entry| entry.content != live)
    {
        cached
            .runtime
            .push(magumu_session_api::RuntimeProjectionEntry {
                position: messages.len(),
                content: live.into(),
            });
        messages.push(runtime_context_message(live));
    }
    Ok(messages)
}
