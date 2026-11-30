//! 一次重建的保护集合；只读取稳定来源，不以provider call_id或正文串组。
#[cfg(test)]
#[path = "protection_properties.rs"]
mod properties;
use super::*;
use std::collections::{BTreeMap, BTreeSet};

/// 保守UTF-8窗口与每工具最近调用数共同保护投影回收；不扩大输入硬预算。
#[derive(
    Clone, Debug, Default, Serialize, Deserialize, ComponentValue, composition_compat::PortableValue,
)]
#[component_value(name = "agent.projection_protection", version = 1)]
pub struct ProjectionProtection {
    /// 最近保守 UTF-8 内容量窗口
    pub recent_tokens: usize,
    /// 精确工具名到最近保留调用数，选中调用时保护完整 owner/结果弧
    pub tool_retention: BTreeMap<String, usize>,
}

impl RecoveryState {
    pub(super) fn protected_messages(
        &self,
        messages: &[Message],
        policy: &ProjectionProtection,
    ) -> BTreeSet<usize> {
        let start = super::projection::protection_start(messages, policy.recent_tokens);
        let mut protected: BTreeSet<_> = (start..messages.len()).collect();
        protected.extend(
            messages
                .iter()
                .enumerate()
                .filter_map(|(ordinal, message)| {
                    let restored = self
                        .sources
                        .get(ordinal)
                        .is_some_and(|entry| self.restored.contains(&entry.reference.message));
                    (message.role == "system" || restored).then_some(ordinal)
                }),
        );
        let groups = self.tool_groups(messages);
        protected.extend(self.retained_tools(messages, &groups, policy));
        // 一条结果或调用owner受保护时，整批调用和结果正文都不能被回收。
        // 同名多slot分别计数，但不拆开同一个owner的协议弧。
        for group in groups.values() {
            if group.iter().any(|ordinal| protected.contains(ordinal)) {
                protected.extend(group);
            }
        }
        protected
    }

    fn tool_groups(&self, messages: &[Message]) -> BTreeMap<u64, Vec<usize>> {
        let mut groups: BTreeMap<_, _> = self
            .sources
            .iter()
            .filter(|entry| {
                messages
                    .get(entry.ordinal)
                    .is_some_and(|m| !m.calls.is_empty())
            })
            .map(|entry| (entry.reference.message, vec![entry.ordinal]))
            .collect();
        for entry in &self.sources {
            if let Some(call) = &entry.reference.call
                && entry.ordinal < messages.len()
                && let Some(group) = groups.get_mut(&call.owner)
            {
                group.push(entry.ordinal);
            }
        }
        groups
    }

    fn retained_tools(
        &self,
        messages: &[Message],
        groups: &BTreeMap<u64, Vec<usize>>,
        policy: &ProjectionProtection,
    ) -> BTreeSet<usize> {
        let mut retained = BTreeSet::new();
        let mut remaining = policy.tool_retention.clone();
        for entry in self.sources.iter().rev() {
            let Some(call) = &entry.reference.call else {
                continue;
            };
            let Some(group) = groups.get(&call.owner) else {
                continue;
            };
            let Some(tool) = messages[group[0]].calls.get(call.slot) else {
                continue;
            };
            let Some(count) = remaining.get_mut(&tool.name) else {
                continue;
            };
            if *count > 0 {
                *count -= 1;
                retained.insert(entry.ordinal);
            }
        }
        retained
    }
}
