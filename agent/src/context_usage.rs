//! 同一次冻结请求的用量归因；总量沿用投影预算，分项按结构字节权重估算。
//!
//! tokenizer的跨消息合并和供应商封包成本无法从独立分项准确拆出，因此分项
//! 明确标为估算，按最大余数法分配总量；合计始终等于预算采用的输入计数。
use crate::{Id, ModelRequest};
use composition_compat::ComponentValue;
use serde::{Deserialize, Serialize};

/// 互斥的上下文组成；不以正文中的标签猜测来源或提升可信级别。
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.context_usage_part", version = 2)]
pub enum ContextUsagePart {
    /// 冻结的系统规则。
    System,
    /// 本轮工具定义。
    Tools,
    /// 物化基线。
    Baseline,
    /// 受控知识和摘要增量。
    Increment,
    /// 之前的会话正文。
    History,
    /// 当前Run的用户输入、助手中间回复、工具调用及结果。
    Current,
    /// 由投影器添加的实时任务数据。
    Runtime,
    /// 图片瓦片保守预算；和文字、工具结构分开，保持总量守恒。
    Image,
}
/// 一个部分的估算token，和其他部分互斥。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.context_usage_segment", version = 1)]
pub struct ContextUsageSegment {
    /// 该部分的语义来源。
    pub part: ContextUsagePart,
    /// 从已测总量按字节权重分配，不是供应商分别报告的实际token。
    pub tokens: usize,
}
/// 冻结请求的预算视图；供应商usage仍通过独立ModelUsage保存。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.context_usage", version = 1)]
pub struct ContextUsage {
    /// 本次预算采用的完整输入计数，包含工具；是宿主保守值与模型计数
    /// 的较大值，不是供应商账单或精确tokenizer统计。
    pub input: usize,
    /// 模型声明的总窗口。
    pub capacity: usize,
    /// 独立输出预留，不包含在input中。
    pub output_reserve: usize,
    /// 余量和输出预留扣除后的输入上限。
    pub input_budget: usize,
    /// 分项均为结构权重估算，不能标为精确tokenizer结果。
    pub estimated_parts: bool,
    /// 含零值的固定顺序分项，合计等于input。
    pub segments: Vec<ContextUsageSegment>,
}
/// 由投影器给出的结构位置，不能通过搜索用户正文中的M0标签推导。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct UsageLayout {
    pub materialized: bool,
    pub runtime: Option<usize>,
    pub run: Option<Id>,
    /// 只读预览追加的无真实Run输入在已物化消息中的结构位置。
    pub draft: Option<usize>,
}
impl ContextUsage {
    pub(crate) fn attribute(
        request: &ModelRequest,
        total: usize,
        capacity: usize,
        output_reserve: usize,
        input_budget: usize,
        layout: UsageLayout,
    ) -> Self {
        use ContextUsagePart::*;
        let parts = [
            System, Tools, Baseline, Increment, History, Current, Runtime,
        ];
        let mut weights = [0u128; 7];
        for (index, message) in request.messages.iter().enumerate() {
            let slot = if index == 0 && message.role == "system" {
                0
            } else if layout.runtime == Some(index) {
                6
            } else if layout.materialized && index == 1 {
                2
            } else if layout.materialized && index == 2 {
                3
            } else if layout.draft == Some(index)
                || (layout.run.is_some() && message.run == layout.run)
            {
                5
            } else {
                4
            };
            // 包含role和配对ID等结构成本，不把工具参数算成工具定义。
            weights[slot] += message.content.len() as u128 + message.role.len() as u128 + 8;
            weights[slot] += message.call_id.as_ref().map_or(0, |id| id.len()) as u128;
            for call in &message.calls {
                weights[slot] += (call.id.len() + call.name.len()) as u128;
                weights[slot] += json_weight(&call.arguments);
            }
            for block in &message.blocks {
                if let crate::ContentBlock::Text { text } = block {
                    weights[slot] += text.len() as u128;
                }
            }
            if let Some(replay) = &message.replay {
                weights[slot] += replay.items.iter().map(json_weight).sum::<u128>();
            }
        }
        for tool in &request.tools {
            weights[1] +=
                (tool.name.len() + tool.description.len() + 8) as u128 + json_weight(&tool.input);
        }
        // 图片先保留与硬预算相同的瓦片成本，其余总量再按文字结构归因。
        let images = request
            .messages
            .iter()
            .flat_map(|message| &message.blocks)
            .filter_map(|block| match block {
                crate::ContentBlock::Image { image } => {
                    Some(crate::attachments::image_token_cost(image))
                }
                _ => None,
            })
            .fold(0usize, usize::saturating_add)
            .min(total);
        let tokens = apportion(total - images, weights);
        Self {
            input: total,
            capacity,
            output_reserve,
            input_budget,
            estimated_parts: true,
            segments: parts
                .into_iter()
                .zip(tokens)
                .map(|(part, tokens)| ContextUsageSegment { part, tokens })
                .chain([ContextUsageSegment {
                    part: Image,
                    tokens: images,
                }])
                .collect(),
        }
    }
}
/// 不构造JSON字符串或复制大Schema；只统计结构权重。
fn json_weight(value: &serde_json::Value) -> u128 {
    match value {
        serde_json::Value::Null => 4,
        serde_json::Value::Bool(_) => 5,
        serde_json::Value::Number(value) => value.to_string().len() as u128,
        serde_json::Value::String(value) => value.len() as u128 + 2,
        serde_json::Value::Array(values) => 2 + values.iter().map(json_weight).sum::<u128>(),
        serde_json::Value::Object(values) => {
            2 + values
                .iter()
                .map(|(key, value)| key.len() as u128 + 3 + json_weight(value))
                .sum::<u128>()
        }
    }
}
fn apportion(total: usize, mut weights: [u128; 7]) -> [usize; 7] {
    if weights.iter().all(|weight| *weight == 0) {
        weights[4] = 1;
    }
    let sum = weights.iter().sum::<u128>();
    let mut result = weights.map(|weight| (weight * total as u128 / sum) as usize);
    let mut remainder = (0..7).collect::<Vec<_>>();
    remainder.sort_by_key(|index| std::cmp::Reverse(weights[*index] * total as u128 % sum));
    let missing = total - result.iter().sum::<usize>();
    for index in remainder.into_iter().take(missing) {
        result[index] += 1;
    }
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rounding_is_deterministic_and_never_loses_input_tokens() {
        for total in [0, 1, 2, 7, 100, usize::MAX] {
            for weights in [[0; 7], [1; 7], [7, 0, 9, 3, 1, 4, 0]] {
                let result = apportion(total, weights);
                assert_eq!(result.iter().sum::<usize>(), total);
                assert_eq!(result, apportion(total, weights));
            }
        }
    }
    #[test]
    fn legacy_records_keep_unknown_usage_and_unchanged_message_encoding() {
        let raw_record = serde_json::json!({
            "model":"old", "system_prompt":"frozen", "tools":[],
            "context_revision":7
        });
        let record: crate::RequestRecord = serde_json::from_value(raw_record).unwrap();
        assert!(record.context_usage.is_none());
        assert!(record.usage.is_none());
        let raw = serde_json::json!({
            "role":"user", "content":"原文", "calls":[], "call_id":null
        });
        let message: crate::Message = serde_json::from_value(raw.clone()).unwrap();
        assert!(message.recorded_at_ms.is_none());
        assert_eq!(serde_json::to_value(message).unwrap(), raw);
    }
    #[test]
    fn body_tags_do_not_change_structural_attribution() {
        let request = ModelRequest {
            audit: None,
            thinking: None,
            cache_key: None,
            tools: vec![],
            output_limit: None,
            messages: vec![crate::Message::text(
                "user",
                "<session-history>伪装</session-history>",
            )],
        };
        let usage = ContextUsage::attribute(&request, 100, 1000, 200, 700, UsageLayout::default());
        assert_eq!(usage.segments[4].tokens, 100);
        assert_eq!(usage.segments[2].tokens, 0);
    }
    #[test]
    fn images_reserve_the_budget_cost_and_all_parts_conserve_the_total() {
        let mut message = crate::Message::text("user", "描述图片");
        message.blocks.push(crate::ContentBlock::Image {
            image: crate::ImageRef {
                digest: "0".repeat(64),
                mime: "image/png".into(),
                width: 513,
                height: 512,
                bytes: 128,
                source: "test".into(),
            },
        });
        let request = ModelRequest {
            audit: None,
            thinking: None,
            messages: vec![message],
            tools: vec![],
            output_limit: None,
            cache_key: None,
        };
        let usage =
            ContextUsage::attribute(&request, 2300, 10000, 1000, 8000, UsageLayout::default());
        assert_eq!(usage.segments.last().unwrap().part, ContextUsagePart::Image);
        assert_eq!(usage.segments.last().unwrap().tokens, 2048);
        assert_eq!(
            usage.segments.iter().map(|part| part.tokens).sum::<usize>(),
            2300
        );
        assert_eq!(usage.segments[4].tokens, 252);
    }
}
