use super::{AlgorithmBuilder, interrupted_calls};
use crate::{
    ContextBuilder, ContextModel, Error, Id, Message, Result, ToolSpec,
};
use std::ops::RangeBounds;

mod selection;
mod session;
mod streaming;
pub use selection::{
    ProjectionMessageFacts, SummaryProjectionSelection,
    SummaryProjectionVerification,
};
pub(super) use session::ProjectionHistory;
pub use session::SummarizedProjection;
pub use streaming::{
    FrozenProjectionPass, FrozenProjectionPlan, FrozenProjectionScan,
    ProjectedHistoryMessage,
};
#[cfg(test)]
mod tests;

/// 冻结工作集在回收投影之后、预算降级之前的请求输入。
#[derive(Clone)]
pub struct FrozenProjectionInput {
    session: Id,
    first_fresh_tool: usize,
    messages: Vec<Message>,
    source_indices: Vec<Option<usize>>,
}

/// 带绝对原文坐标的预算投影。
pub struct IndexedProjection {
    /// 按请求顺序排列的消息。
    pub messages: Vec<Message>,
    /// 完整请求的输入计数，包含工具定义。
    pub tokens: usize,
    /// 与消息逐项对齐；派生消息没有原文坐标。
    pub source_indices: Vec<Option<usize>>,
}

impl FrozenProjectionInput {
    /// 以已装配的 system 正文和运行状态开始请求。
    /// `first_fresh_tool` 是原文末尾最新工具批次首个结果的绝对坐标；
    /// 如果末尾没有紧随调用的连续工具结果，使用原文总条数。
    pub fn new(
        session: Id,
        system: &str,
        live: &str,
        first_fresh_tool: usize,
    ) -> Self {
        Self {
            session,
            first_fresh_tool,
            messages: vec![
                Message::text("system", system),
                super::runtime_context_message(live),
            ],
            source_indices: vec![None, None],
        }
    }

    /// 按请求顺序加入已应用可见性规则的原文；绝对坐标可有间隔。
    pub fn push_source(&mut self, index: usize, message: Message) {
        self.messages.push(message);
        self.source_indices.push(Some(index));
    }

    /// 按请求顺序加入没有原文坐标的历史说明。
    pub fn push_derived(&mut self, message: Message) {
        self.messages.push(message);
        self.source_indices.push(None);
    }

    pub(super) fn sources(&self) -> impl Iterator<Item = (usize, &Message)> {
        self.messages
            .iter()
            .zip(&self.source_indices)
            .filter_map(|(message, index)| index.map(|i| (i, message)))
    }

    pub(super) fn validate_source_extent(&self, count: usize) -> Result<()> {
        if self.first_fresh_tool > count {
            return Err(Error::Protocol("新鲜工具批次坐标越界".into()));
        }
        let mut previous = None;
        for (ordinal, _) in self.sources() {
            if ordinal >= count || previous.is_some_and(|last| last >= ordinal)
            {
                return Err(Error::Protocol(
                    "物化投影原文坐标越界或失序".into(),
                ));
            }
            previous = Some(ordinal);
        }
        Ok(())
    }

    /// 补齐缺失工具回执，再按统一规则降级和计数。
    pub fn build(
        self,
        builder: &ContextBuilder,
        tools: &[ToolSpec],
        model: &dyn ContextModel,
    ) -> Result<IndexedProjection> {
        self.project(&AlgorithmBuilder::from(builder), tools, model)
    }

    pub(super) fn project(
        mut self,
        builder: &AlgorithmBuilder,
        tools: &[ToolSpec],
        model: &dyn ContextModel,
    ) -> Result<IndexedProjection> {
        for index in interrupted_calls::complete(&mut self.messages) {
            self.source_indices.insert(index, None);
        }
        let tokens = model.input_tokens(&self.messages, tools)?;
        let budget = builder.budget()?;
        // Requests already under the soft budget need no degradation copy.
        let (tokens, originals) = if tokens > soft_limit(budget) {
            let originals = self.messages.clone();
            let tokens =
                self.fit_budget(&originals, budget, tokens, tools, model)?;
            (tokens, Some(originals))
        } else {
            (tokens, None)
        };
        self.report(originals.as_deref(), tokens, budget, tools.len())?;
        Ok(IndexedProjection {
            messages: self.messages,
            tokens,
            source_indices: self.source_indices,
        })
    }

    fn fit_budget(
        &mut self,
        originals: &[Message],
        budget: usize,
        mut tokens: usize,
        tools: &[ToolSpec],
        model: &dyn ContextModel,
    ) -> Result<usize> {
        let first_fresh_tool = self.first_fresh_tool;
        let mut level = ProjectionDegradation::default();
        while let Some(next) = level.next(tokens, budget) {
            if next.older_tools != level.older_tools {
                self.degrade_tools(
                    originals,
                    ..first_fresh_tool,
                    OLDER_TOOL_LIMITS[level.older_tools],
                )?;
            } else if next.older_assistants != level.older_assistants {
                self.degrade_assistants(
                    originals,
                    OLDER_ASSISTANT_LIMITS[level.older_assistants],
                );
            } else {
                self.degrade_tools(
                    originals,
                    first_fresh_tool..,
                    FRESH_TOOL_LIMITS[level.fresh_tools],
                )?;
            }
            tokens = model.input_tokens(&self.messages, tools)?;
            level = next;
        }
        Ok(tokens)
    }

    fn degrade_tools(
        &mut self,
        originals: &[Message],
        range: impl RangeBounds<usize>,
        limit: usize,
    ) -> Result<()> {
        for ((message, source), index) in self
            .messages
            .iter_mut()
            .zip(originals)
            .zip(&self.source_indices)
        {
            if let Some(index) = *index
                && message.role == "tool"
                && range.contains(&index)
            {
                message.content = project_tool(source, index, limit)?;
            }
        }
        Ok(())
    }

    fn degrade_assistants(&mut self, originals: &[Message], limit: usize) {
        let protected_start = self.first_fresh_tool.saturating_sub(1);
        for ((message, source), index) in self
            .messages
            .iter_mut()
            .zip(originals)
            .zip(&self.source_indices)
        {
            let Some(index) = *index else { continue };
            if message.role == "assistant"
                && index < protected_start
                && let Some(content) = project_assistant(source, index, limit)
            {
                message.content = content;
            }
        }
    }

    fn report(
        &self,
        originals: Option<&[Message]>,
        tokens: usize,
        budget: usize,
        tools: usize,
    ) -> Result<()> {
        if tokens > budget {
            tracing::warn!(
                event = "context_budget_exceeded",
                session = self.session,
                input_tokens = tokens,
                input_budget = budget,
                "上下文仍超过输入预算"
            );
            return Err(Error::ContextBudgetExceeded);
        }
        let changed = |role| {
            self.messages
                .iter()
                .zip(originals.unwrap_or_default())
                .filter(|(message, source)| {
                    message.role == role && message.content != source.content
                })
                .count()
        };
        tracing::debug!(
            event = "context_prepared",
            session = self.session,
            input_tokens = tokens,
            input_budget = budget,
            messages = self.messages.len(),
            tools = tools,
            projected_tools = changed("tool"),
            projected_assistant_messages = changed("assistant"),
            "上下文准备完成"
        );
        Ok(())
    }
}

const OLDER_TOOL_LIMITS: [usize; 3] = [2048, 512, 0];
const OLDER_ASSISTANT_LIMITS: [usize; 3] = [2048, 512, 256];
const FRESH_TOOL_LIMITS: [usize; 2] = [2048, 512];

fn soft_limit(budget: usize) -> usize {
    budget - budget.div_ceil(5)
}

fn project_tool(
    source: &Message,
    index: usize,
    limit: usize,
) -> Result<String> {
    if source.content.len() <= limit + 512 {
        return Ok(source.content.clone());
    }
    let value = serde_json::from_str::<serde_json::Value>(&source.content).ok();
    let body = value
        .as_ref()
        .and_then(|v| {
            v["result"]["content"]
                .as_str()
                .or_else(|| v["result"]["text"].as_str())
                .or_else(|| v["result"]["stdout"].as_str())
                .or_else(|| v["preview"].as_str())
        })
        .unwrap_or(&source.content);
    let mut projected = serde_json::json!({
        "ok":value.as_ref().and_then(|v|v["ok"].as_bool()),
        "tool_result_preview":body.chars().take(limit).collect::<String>(),
        "truncated":true,"source_message":index
    });
    if limit > 0 {
        projected["read_with"] = serde_json::json!("history.read");
    }
    if let Some(error) = value.as_ref().and_then(|v| v.get("error")) {
        projected["error_preview"] = serde_json::json!(
            error.to_string().chars().take(256).collect::<String>()
        );
    }
    // 恢复说明放在宿主规则中只写一次，避免大量旧结果的占位本身耗尽预算
    Ok(serde_json::to_string(&projected)?)
}

/// Cumulative degradation selected by counting each complete request in order.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ProjectionDegradation {
    older_tools: usize,
    older_assistants: usize,
    fresh_tools: usize,
}

impl ProjectionDegradation {
    /// Select the next dense budget step. `None` indicates that the current
    /// input fits or all steps are exhausted. Check the hard budget as well.
    pub fn next(self, tokens: usize, budget: usize) -> Option<Self> {
        if tokens > soft_limit(budget)
            && self.older_tools < OLDER_TOOL_LIMITS.len()
        {
            return Some(Self {
                older_tools: self.older_tools + 1,
                ..self
            });
        }
        if tokens <= budget {
            return None;
        }
        if self.older_assistants < OLDER_ASSISTANT_LIMITS.len() {
            return Some(Self {
                older_assistants: self.older_assistants + 1,
                ..self
            });
        }
        (self.fresh_tools < FRESH_TOOL_LIMITS.len()).then(|| Self {
            fresh_tools: self.fresh_tools + 1,
            ..self
        })
    }
}

fn project_assistant(
    source: &Message,
    index: usize,
    limit: usize,
) -> Option<String> {
    (source.content.len() > limit + 256).then(|| {
        format!(
            "历史助手消息摘录（非完整记录；source_message={index}）：\n\
         {}\n[原文保留，可通过 history.read 恢复]",
            source.content.chars().take(limit).collect::<String>()
        )
    })
}
