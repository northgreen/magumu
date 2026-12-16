//! 历史摘要发布的来源/代次/闭合弧校验；成功候选与回收排队作为一个状态提交
use super::*;

/// 多层候选必须一次发布，任何一层失效都不能提前推进覆盖范围。
/// revision/generation 须匹配生成输入；按 1..N 排列且各层 sources 完全一致
/// 失效代次为 InvalidLease，非法层/来源/闭合弧为 InvalidSummary
pub(super) fn publish_layers(
    this: &mut RecoveryState,
    messages: &[Message],
    revision: u64,
    generation: u64,
    layers: Vec<Compartment>,
) -> RecoveryResult<()> {
    if generation != this.historian_generation {
        return Err(RecoveryError::InvalidLease);
    }
    if layers.is_empty() || layers.len() > 4 {
        return Err(RecoveryError::InvalidSummary);
    }
    let sources = layers[0].sources.clone();
    let mut candidate = this.clone();
    for (index, layer) in layers.into_iter().enumerate() {
        if layer.level != (index + 1) as u8 || layer.sources != sources {
            return Err(RecoveryError::InvalidSummary);
        }
        candidate.historian_generation = generation;
        candidate.publish_compartment(messages, revision, generation, layer)?;
    }
    *this = candidate;
    Ok(())
}

/// 宿主在不可变闭合前缀上生成候选；发布与stamp队列作为一个状态提交。
/// 任何验证失败都不修改范围、旧摘要、队列或租约代次。
pub(super) fn publish_compartment(
    this: &mut RecoveryState,
    messages: &[Message],
    revision: u64,
    generation: u64,
    candidate: Compartment,
) -> RecoveryResult<()> {
    let publication = stage_compartment(
        this,
        messages,
        revision,
        generation,
        candidate,
        |source| this.locate(source, messages),
    )?;
    publication.apply(this);
    Ok(())
}

pub(super) struct CompartmentPublication {
    pub(super) compartment: Compartment,
    operations: Vec<ProjectionOperation>,
    next_operation: u64,
    pending_tokens: usize,
    generation: u64,
}

impl CompartmentPublication {
    pub(super) fn apply(self, state: &mut RecoveryState) {
        state.operations.extend(self.operations);
        state.next_operation = self.next_operation;
        state.stats.pending_tokens = self.pending_tokens;
        state.compartments.push(self.compartment);
        state.historian_generation = self.generation;
    }
}

pub(super) fn stage_compartment(
    this: &RecoveryState,
    messages: &[Message],
    revision: u64,
    generation: u64,
    candidate: Compartment,
    mut locate: impl FnMut(&SourceRef) -> RecoveryResult<usize>,
) -> RecoveryResult<CompartmentPublication> {
    if generation != this.historian_generation
        || candidate.generation != generation
    {
        return Err(RecoveryError::InvalidLease);
    }
    if candidate.source_revision != revision
        || candidate.sources.is_empty()
        || !(1..=4).contains(&candidate.level)
        || candidate.text.trim().is_empty()
    {
        return Err(RecoveryError::InvalidSummary);
    }
    if candidate.text.len() > candidate.budget || candidate.budget > 65536 {
        return Err(RecoveryError::BudgetExceeded);
    }
    let mut start = None;
    let mut previous = None;
    for source in &candidate.sources {
        if source.part != SourcePart::Message {
            return Err(RecoveryError::InvalidSummary);
        }
        let ordinal = locate(source)?;
        start.get_or_insert(ordinal);
        if previous.is_some_and(|index| ordinal != index + 1) {
            return Err(RecoveryError::InvalidSummary);
        }
        previous = Some(ordinal);
    }
    let range = start.unwrap()..previous.unwrap() + 1;
    if super::super::digest(&messages[range.clone()]) != candidate.digest
        || !closed(messages, range.clone())?
    {
        return Err(RecoveryError::InvalidSummary);
    }
    stage_operations(this, messages, revision, candidate, range.start)
}

fn stage_operations(
    state: &RecoveryState,
    messages: &[Message],
    revision: u64,
    compartment: Compartment,
    start: usize,
) -> RecoveryResult<CompartmentPublication> {
    let mut operations = Vec::new();
    let mut next_operation = state.next_operation;
    let mut pending_tokens = state.stats.pending_tokens;
    // Index the existing reductions once; the covered range may be large.
    let mut queued: std::collections::BTreeSet<_> = state
        .operations
        .iter()
        .map(|op| {
            let source = &op.source;
            (source.project.id.as_str(), source.session, source.message)
        })
        .collect();
    for (source, message) in compartment.sources.iter().zip(&messages[start..])
    {
        if !queued.insert((
            source.project.id.as_str(),
            source.session,
            source.message,
        )) {
            continue;
        }
        let operation = projection::pending_operation(
            next_operation,
            source.clone(),
            revision,
        )?;
        next_operation = operation.id;
        pending_tokens =
            pending_tokens.saturating_add(projection::mass(message));
        operations.push(operation);
    }
    let generation = state
        .historian_generation
        .checked_add(1)
        .ok_or(RecoveryError::InvalidLease)?;
    Ok(CompartmentPublication {
        compartment,
        operations,
        next_operation,
        pending_tokens,
        generation,
    })
}

fn closed(
    messages: &[Message],
    range: std::ops::Range<usize>,
) -> RecoveryResult<bool> {
    // 后续消息可以确认中断；只记录候选两端是否落在完整组边界。
    let mut start = false;
    let mut end = false;
    super::super::interrupted_calls::visit_closed_groups(
        messages,
        |group, _| {
            start |= group.start == range.start;
            end |= group.end == range.end;
            Ok(())
        },
    )?;
    Ok(start && end)
}
