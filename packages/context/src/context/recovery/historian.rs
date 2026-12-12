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
    let mut selected = Vec::new();
    let mut start = None;
    let mut previous = None;
    for source in &candidate.sources {
        if source.part != SourcePart::Message {
            return Err(RecoveryError::InvalidSummary);
        }
        let ordinal = this.locate(source, messages)?;
        start.get_or_insert(ordinal);
        if previous.is_some_and(|index| ordinal != index + 1) {
            return Err(RecoveryError::InvalidSummary);
        }
        previous = Some(ordinal);
        selected.push(messages[ordinal].clone());
    }
    let range = start.unwrap()..previous.unwrap() + 1;
    if super::super::digest(&selected) != candidate.digest
        || !closed(messages, range)?
    {
        return Err(RecoveryError::InvalidSummary);
    }
    let mut next = this.clone();
    for source in &candidate.sources {
        next.reduce(messages, source.clone(), revision)?;
    }
    next.compartments.push(candidate);
    next.historian_generation += 1;
    *this = next;
    Ok(())
}

fn closed(
    messages: &[Message],
    range: std::ops::Range<usize>,
) -> RecoveryResult<bool> {
    // 全文中的后续消息可确认中断；选区两端必须保持完整原文组。
    let groups = super::super::interrupted_calls::closed_groups(messages)?;
    Ok(groups.iter().any(|group| group.start == range.start)
        && groups.iter().any(|group| group.end == range.end))
}
