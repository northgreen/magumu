//! 同一次冻结请求的用量归因；总量沿用校准预算，分项按固定公式权重估算。
//!
//! tokenizer的跨消息合并和供应商封包成本无法从独立分项准确拆出，因此分项
//! 明确标为估算，按最大余数法分配总量；合计始终等于预算采用的输入计数。
use crate::{
    ContextUsage, ContextUsagePart, ContextUsageSegment, Id, ModelRequest,
};
use crate::{Error, Result};

/// 模型中立计数器返回的结构权重和图片独立成本。
pub struct UsageWeights {
    messages: Vec<u64>,
    tools: Vec<u64>,
    images: usize,
}
impl UsageWeights {
    /// 使用模型领域权重和同一离线预算路径计算图片独立成本。
    pub fn measure(request: &ModelRequest) -> Result<Self> {
        use magumu_model::calculation::{CountingInput, TokenWeights};
        let input = crate::TokenInput::Request {
            messages: request.messages.clone(),
            tools: request.tools.clone(),
        };
        let CountingInput::Request(neutral) = crate::counting::neutral(&input)?
        else {
            unreachable!("完整请求保持其计数类型")
        };
        let tools = magumu_model::calculation::weights(&neutral)
            .map_err(|error| Error::Protocol(error.to_string()))?
            .tools;
        let mut messages = Vec::with_capacity(request.messages.len());
        for message in &neutral.messages {
            let mut single = neutral.clone();
            single.messages = vec![message.clone()];
            single.tools.clear();
            messages.push(
                magumu_model::calculation::weights(&single)
                    .map_err(|error| Error::Protocol(error.to_string()))?
                    .messages
                    .into_iter()
                    .sum(),
            );
        }
        let original = crate::counting::snapshot(&input)?.base();
        let mut text_only = request.messages.clone();
        for message in &mut text_only {
            message.blocks.retain(|block| {
                matches!(block, crate::ContentBlock::Text { .. })
            });
        }
        let without_images =
            crate::counting::snapshot(&crate::TokenInput::Request {
                messages: text_only,
                tools: request.tools.clone(),
            })?
            .base();
        Ok(Self::from_neutral(
            TokenWeights { messages, tools },
            original.saturating_sub(without_images),
        ))
    }

    /// 图片成本沿模型领域的同一预算计算路径冻结。
    pub fn from_neutral(
        weights: magumu_model::calculation::TokenWeights,
        images: usize,
    ) -> Self {
        Self {
            messages: weights.messages,
            tools: weights.tools,
            images,
        }
    }
}

/// 冻结请求的结构归因算法。
pub trait ContextUsageExt {
    /// 分项使用最大余数法，合计保持完整输入计数。
    fn attribute(
        request: &ModelRequest,
        total: usize,
        capacity: usize,
        output_reserve: usize,
        input_budget: usize,
        layout: UsageLayout,
        weights: &UsageWeights,
    ) -> Result<Self>
    where
        Self: Sized;
}

/// 由投影器给出的结构位置，不能通过搜索用户正文中的M0标签推导。
#[derive(Clone, Copy, Debug, Default)]
pub struct UsageLayout {
    /// 请求是否包含显式 M0/M1 槽位。
    pub materialized: bool,
    /// 当前运行状态的位置；先前快照按历史归因。
    pub runtime: Option<usize>,
    /// 当前实际 Run 身份。
    pub run: Option<Id>,
    /// 只读预览追加的无真实Run输入在已物化消息中的结构位置。
    pub draft: Option<usize>,
}
impl ContextUsageExt for ContextUsage {
    fn attribute(
        request: &ModelRequest,
        total: usize,
        capacity: usize,
        output_reserve: usize,
        input_budget: usize,
        layout: UsageLayout,
        weights: &UsageWeights,
    ) -> Result<Self> {
        if weights.messages.len() != request.messages.len()
            || weights.tools.len() != request.tools.len()
        {
            return Err(Error::Protocol("计数权重与冻结请求长度失配".into()));
        }
        use ContextUsagePart::*;
        let parts = [
            System, Tools, Baseline, Increment, History, Current, Runtime,
        ];
        let neutral = weights;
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
            let text = neutral.messages[index];
            weights[slot] += text as u128;
        }
        for weight in &neutral.tools {
            weights[1] += *weight as u128;
        }
        // 图片先保留与硬预算相同的瓦片成本，其余总量再按文字结构归因。
        let images = neutral.images.min(total);
        let tokens = apportion(total - images, weights);
        Ok(Self {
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
        })
    }
}
fn apportion(total: usize, mut weights: [u128; 7]) -> [usize; 7] {
    if weights.iter().all(|weight| *weight == 0) {
        weights[4] = 1;
    }
    let sum = weights.iter().sum::<u128>();
    let mut result =
        weights.map(|weight| (weight * total as u128 / sum) as usize);
    let mut remainder = (0..7).collect::<Vec<_>>();
    remainder.sort_by_key(|index| {
        std::cmp::Reverse(weights[*index] * total as u128 % sum)
    });
    let missing = total - result.iter().sum::<usize>();
    for index in remainder.into_iter().take(missing) {
        result[index] += 1;
    }
    result
}
