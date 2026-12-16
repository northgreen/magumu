//! 原子生成新基线；公共预算算法输出原文坐标，不能通过文本匹配猜来源。
use super::*;
use crate::ContextBuilder;

pub(super) struct Inputs<'a> {
    pub session: &'a Session,
    pub system: &'a str,
    pub live: &'a str,
    pub tools: &'a [ToolSpec],
    pub model: &'a dyn Model,
    pub model_name: &'a str,
    pub now: u64,
}
/// Complete-history metadata from the same frozen view as the projection.
pub struct FrozenFoldSource<'a> {
    /// Project identity.
    pub project: &'a str,
    /// Cached epoch, or the retained recovery epoch if there is no cache.
    pub previous_epoch: u64,
    /// Absolute count, including unselected sources.
    pub source_count: usize,
    /// Materialization fingerprint of the complete source history.
    pub source_digest: u64,
    /// Fingerprint of hidden, deleted and restored sources.
    pub visibility_digest: u64,
    /// Fingerprint of published summaries and compartments.
    pub summaries_digest: u64,
    /// Number of published summaries.
    pub summaries_count: usize,
    /// Number of published compartments.
    pub compartments_count: usize,
    /// Fingerprint of the selected tool sources.
    pub selection_digest: u64,
}

/// Request parameters for folding a frozen projection into a new baseline.
pub struct FrozenFoldRequest<'a> {
    /// Metadata for the view that supplied the selected messages.
    pub source: FrozenFoldSource<'a>,
    /// Runtime text used to build the frozen projection.
    pub live: &'a str,
    /// Ordered model-visible tool definitions used for projection and counting.
    pub tools: &'a [ToolSpec],
    /// Model used to count the complete request.
    pub model: &'a dyn Model,
    /// Model alias associated with the baseline.
    pub model_name: &'a str,
    /// Activity timestamp in milliseconds.
    pub now: u64,
    /// Reason for replacing the baseline.
    pub reason: MaterializationReason,
}

impl FrozenFoldRequest<'_> {
    /// Fold selected sources after visibility projection, including budget retry.
    pub fn fold(
        &self,
        builder: &ContextBuilder,
        input: &FrozenProjectionInput,
    ) -> Result<MaterializedProjection> {
        self.fold_indexed(&AlgorithmBuilder::from(builder), input)
    }

    fn fold_indexed(
        &self,
        builder: &AlgorithmBuilder,
        input: &FrozenProjectionInput,
    ) -> Result<MaterializedProjection> {
        input.validate_source_extent(self.source.source_count)?;
        fold_with(builder, |adjusted| {
            let projection =
                input.clone().project(adjusted, self.tools, self.model)?;
            let mut sources = input.sources();
            self.assemble_fold(
                projection,
                builder.budget()?,
                |ordinal, message| {
                    let Some((source, original)) = sources.next() else {
                        return Err(Error::Protocol(
                            "物化缺少投影原文坐标".into(),
                        ));
                    };
                    if ordinal != source {
                        return Err(Error::Protocol(
                            "物化投影原文坐标失配".into(),
                        ));
                    }
                    Ok(message != original)
                },
            )
        })
    }

    fn assemble_fold(
        &self,
        projection: IndexedProjection,
        budget: usize,
        changed: impl FnMut(usize, &Message) -> Result<bool>,
    ) -> Result<MaterializedProjection> {
        let history = FoldHistory::from_projection(
            projection,
            self.source.source_count,
            self.live,
            changed,
        )?;
        let mut materialization =
            self.baseline(history.system, history.m0, history.entries, budget)?;
        let messages =
            assemble(&mut materialization, history.messages, self.live)?;
        let tokens = count_tokens(&messages, self.tools, self.model)?;
        materialization.folded_tokens = tokens;
        Ok(MaterializedProjection {
            messages,
            tokens,
            materialization,
        })
    }

    fn baseline(
        &self,
        system: Message,
        m0: String,
        entries: Vec<FrozenProjectionEntry>,
        budget: usize,
    ) -> Result<ContextMaterialization> {
        let source = &self.source;
        let epoch = source
            .previous_epoch
            .checked_add(1)
            .ok_or_else(|| Error::Protocol("上下文物化代次耗尽".into()))?;
        Ok(ContextMaterialization {
            format_version: FORMAT_VERSION,
            system_digest: fingerprint(&system.content)?,
            system,
            epoch,
            model: self.model_name.into(),
            project: source.project.into(),
            tools_digest: tools_digest(self.tools)?,
            selection_digest: source.selection_digest,
            budget,
            source_count: source.source_count,
            source_digest: source.source_digest,
            visibility_digest: source.visibility_digest,
            summaries_digest: source.summaries_digest,
            summaries_count: source.summaries_count,
            compartments_count: source.compartments_count,
            baseline_summaries_count: source.summaries_count,
            baseline_compartments_count: source.compartments_count,
            m0,
            m1: HISTORY_SINCE_EMPTY.into(),
            entries,
            runtime: Vec::new(),
            last_used_ms: self.now,
            folded_tokens: 0,
            reason: self.reason,
        })
    }
}

struct FoldHistory {
    system: Message,
    m0: String,
    entries: Vec<FrozenProjectionEntry>,
    messages: Vec<Message>,
}

impl FoldHistory {
    fn from_projection(
        projection: IndexedProjection,
        source_count: usize,
        live: &str,
        mut changed: impl FnMut(usize, &Message) -> Result<bool>,
    ) -> Result<Self> {
        let IndexedProjection {
            messages,
            source_indices,
            ..
        } = projection;
        if messages.len() != source_indices.len()
            || !source_indices.starts_with(&[None, None])
            || messages[0].role != "system"
            || messages[1] != runtime_context_message(live)
        {
            return Err(Error::Protocol("物化投影头部或坐标失配".into()));
        }
        let derived = derived_history(&messages, &source_indices);
        let mut pairs = messages.into_iter().zip(source_indices);
        let (system, _) = pairs.next().expect("validated system slot");
        let mut entries = Vec::new();
        let mut history = Vec::new();
        for (message, ordinal) in pairs.skip(1) {
            let Some(ordinal) = ordinal else { continue };
            if ordinal >= source_count
                || entries.last().is_some_and(
                    |entry: &FrozenProjectionEntry| entry.ordinal >= ordinal,
                )
            {
                return Err(Error::Protocol(
                    "物化投影原文坐标越界或失序".into(),
                ));
            }
            entries.push(FrozenProjectionEntry {
                ordinal,
                projected: changed(ordinal, &message)?.then(|| message.clone()),
            });
            history.push(message);
        }
        Ok(Self {
            system,
            m0: format!("<session-history>\n{derived}\n</session-history>"),
            entries,
            messages: history,
        })
    }
}

fn fold_with(
    builder: &AlgorithmBuilder,
    mut candidate: impl FnMut(&AlgorithmBuilder) -> Result<MaterializedProjection>,
) -> Result<MaterializedProjection> {
    let initial = candidate(builder)?;
    let budget = builder.budget()?;
    if initial.tokens <= budget {
        return Ok(initial);
    }
    // 只按实际超额给骨架让出预算，不能固定多扣token而提前改写历史。
    let reserve = (initial.tokens - budget).saturating_add(128);
    // Release the rejected request and its materialization before rebuilding.
    drop(initial);
    let reduced = AlgorithmBuilder {
        margin: builder.margin.saturating_add(reserve),
        ..builder.clone()
    };
    let adjusted = candidate(&reduced)?;
    if adjusted.tokens > budget {
        return Err(Error::ContextBudgetExceeded);
    }
    Ok(adjusted)
}

impl AlgorithmBuilder {
    pub(super) fn fold(
        &self,
        input: &Inputs<'_>,
        reason: MaterializationReason,
    ) -> Result<MaterializedProjection> {
        let request = FrozenFoldRequest {
            source: FrozenFoldSource::from_session(input.session)?,
            live: input.live,
            tools: input.tools,
            model: input.model,
            model_name: input.model_name,
            now: input.now,
            reason,
        };
        let projection = FrozenProjectionInput::from_session(
            input.session,
            input.system,
            input.live,
            input.tools,
        );
        request.fold_indexed(self, &projection)
    }
}

impl<'a> FrozenFoldSource<'a> {
    /// Compute fold metadata without copying original messages.
    pub fn from_session(session: &'a Session) -> Result<Self> {
        let recovery = &session.recovery;
        let source_count = session.messages.len();
        Ok(Self {
            project: &recovery.project.id,
            previous_epoch: recovery
                .materialized
                .as_ref()
                .map_or(recovery.materialization_epoch, |cached| cached.epoch),
            source_count,
            source_digest: sources_digest(session, source_count)?,
            visibility_digest: visibility_digest(session)?,
            summaries_digest: summaries_digest(session)?,
            summaries_count: session.summaries.len(),
            compartments_count: recovery.compartments.len(),
            selection_digest: fingerprint(&recovery.tool_selection)?,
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
