use super::*;

/// 摘要只携带原文来源，不能成为权限或系统指令。
#[derive(Clone, Debug, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "agent.compartment", version = 1)]
pub struct Compartment {
    pub level: u8,
    pub sources: Vec<SourceRef>,
    pub source_revision: u64,
    pub digest: u64,
    pub text: String,
    pub generator: String,
    pub budget: usize,
    pub generation: u64,
}

impl RecoveryState {
    /// 多层候选必须一次发布，任何一层失效都不能提前推进覆盖范围。
    pub fn publish_layers(
        &mut self,
        messages: &[Message],
        revision: u64,
        generation: u64,
        layers: Vec<Compartment>,
    ) -> RecoveryResult<()> {
        if generation != self.historian_generation {
            return Err(RecoveryError::InvalidLease);
        }
        if layers.is_empty() || layers.len() > 4 {
            return Err(RecoveryError::InvalidSummary);
        }
        let sources = layers[0].sources.clone();
        let mut candidate = self.clone();
        for (index, layer) in layers.into_iter().enumerate() {
            if layer.level != (index + 1) as u8 || layer.sources != sources {
                return Err(RecoveryError::InvalidSummary);
            }
            candidate.historian_generation = generation;
            candidate.publish_compartment(messages, revision, generation, layer)?;
        }
        *self = candidate;
        Ok(())
    }

    /// 宿主在不可变闭合前缀上生成候选；发布与stamp队列作为一个状态提交。
    /// 任何验证失败都不修改范围、旧摘要、队列或租约代次。
    pub fn publish_compartment(
        &mut self,
        messages: &[Message],
        revision: u64,
        generation: u64,
        candidate: Compartment,
    ) -> RecoveryResult<()> {
        if generation != self.historian_generation || candidate.generation != generation {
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
        let mut previous = None;
        for source in &candidate.sources {
            if source.part != SourcePart::Message {
                return Err(RecoveryError::InvalidSummary);
            }
            let ordinal = self.locate(source, messages)?;
            if previous.is_some_and(|index| ordinal != index + 1) {
                return Err(RecoveryError::InvalidSummary);
            }
            previous = Some(ordinal);
            selected.push(messages[ordinal].clone());
        }
        if super::super::digest(&selected) != candidate.digest || !closed(&selected) {
            return Err(RecoveryError::InvalidSummary);
        }
        let mut next = self.clone();
        for source in &candidate.sources {
            next.reduce(messages, source.clone(), revision)?;
        }
        next.compartments.push(candidate);
        next.historian_generation += 1;
        *self = next;
        Ok(())
    }
}

fn closed(messages: &[Message]) -> bool {
    let mut open = std::collections::BTreeSet::new();
    for message in messages {
        for call in &message.calls {
            if !open.insert(call.id.clone()) {
                return false;
            }
        }
        if let Some(id) = &message.call_id
            && !open.remove(id)
        {
            return false;
        }
    }
    open.is_empty()
}
