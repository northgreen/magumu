//! 显式业务任务的持久费用准入与完成协议；所有事实归唯一 Actor。
use crate::coordinator::Engine;
use crate::*;
use composition_compat::{ComponentValue, PortableValue};
use serde::{Deserialize, Serialize};

/// 用户选择的任务硬预算；创建边缘将请求次数缺省冻结为 max_steps。
#[derive(
    Clone,
    Debug,
    Default,
    PartialEq,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
    ComponentValue,
    PortableValue,
)]
#[serde(default, deny_unknown_fields)]
#[component_value(name = "agent.task_budget", version = 1)]
pub struct TaskBudget {
    /// 实际模型请求次数，包含重试、故障转移与上下文生成。
    #[schemars(range(min = 1))]
    pub max_model_requests: Option<u64>,
    /// 累计输入 token 准入上限。
    #[schemars(range(min = 1))]
    pub max_input_tokens: Option<u64>,
    /// 累计输出 token 预留上限。
    #[schemars(range(min = 1))]
    pub max_output_tokens: Option<u64>,
    /// 模型提交的工具调用次数，包含完成调用和失败调用。
    #[schemars(range(min = 1))]
    pub max_tool_calls: Option<u64>,
}
impl TaskBudget {
    /// 创建时冻结默认请求次数；无限轮次保持无上限，显式预算优先。
    pub(crate) fn freeze(mut self, max_steps: Option<usize>) -> Result<Self> {
        self.max_model_requests = self
            .max_model_requests
            .or(max_steps.map(|steps| steps as u64));
        if [
            self.max_model_requests,
            self.max_input_tokens,
            self.max_output_tokens,
            self.max_tool_calls,
        ]
        .into_iter()
        .flatten()
        .any(|value| value == 0)
        {
            return Err(Error::InvalidArguments("任务预算必须为正整数".into()));
        }
        Ok(self)
    }
}

/// 已落盘的保守费用预留；失败、取消及未知供应商用量保留原预留。
#[derive(
    Clone, Debug, Default, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.task_usage", version = 1)]
pub struct TaskUsage {
    /// 所有已准入的真实生成尝试。
    pub model_requests: u64,
    /// 已预留的完整输入 token。
    pub input_tokens: u64,
    /// 已预留的输出 token。
    pub output_tokens: u64,
    /// 已准入的模型工具调用。
    pub tool_calls: u64,
}

/// 明确耗尽的任务预算维度。
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.task_budget_dimension", version = 1)]
pub enum TaskBudgetDimension {
    /// 模型请求次数。
    ModelRequests,
    /// 输入 token。
    InputTokens,
    /// 输出 token。
    OutputTokens,
    /// 工具调用次数。
    ToolCalls,
}
/// 完成工具的拒绝原因；参数无法改变目标身份。
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.task_completion_rejection", version = 1)]
pub enum TaskCompletionRejection {
    /// 当前主体属于普通会话或内部子域。
    NotExplicitTask,
    /// 主体、当前 Run 或 lease 已过期。
    Stale,
    /// 当前租约已接受过完成。
    AlreadyCompleted,
    /// 已取消或请求停止。
    Cancelled,
    /// 同一模型批次还包含其他调用。
    MixedBatch,
}
/// 已通过检查点确认的任务执行完成事实；人工验收仍独立执行。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.task_completion", version = 1)]
pub struct TaskCompletion {
    /// 实际提交者。
    pub agent: Id,
    /// 精确 Run。
    pub run: Id,
    /// 完成所绑定的执行租约。
    pub lease: u64,
    /// 模型提交的结果说明，作为数据保存。
    pub summary: String,
}

fn add(
    value: u64,
    increment: u64,
    limit: Option<u64>,
    dimension: TaskBudgetDimension,
) -> Result<u64> {
    value
        .checked_add(increment)
        .filter(|total| limit.is_none_or(|limit| *total <= limit))
        .ok_or(Error::TaskBudgetExceeded(dimension))
}

impl Engine {
    /// 每次真实生成和重试先落盘预留；拒绝发生在模型调用之前。
    pub(crate) fn admit_task_model(
        &mut self,
        run: Id,
        input: u64,
        output: Option<usize>,
        retry: bool,
    ) -> Result<Option<usize>> {
        self.snapshot.runs.get(&run).ok_or(Error::Cancelled)?;
        let control = self.controls.get(&run).ok_or(Error::Cancelled)?;
        if control.cancel.is_cancelled() || control.stop.is_cancelled() {
            return Err(Error::Cancelled);
        }
        // 内部子域也计入最近显式父任务；普通会话保持原有模型限额。
        let mut owner = run;
        while let Some(domain) = self.snapshot.subagents.get(&owner) {
            let Some(parent) = domain.parent_run else {
                break;
            };
            owner = parent;
        }
        let root = self.snapshot.runs.get(&owner).ok_or(Error::Cancelled)?;
        if !matches!(root.subject, ExecutionSubject::Task(_)) {
            return Ok(output);
        }
        let task = self
            .snapshot
            .tasks
            .get(&root.task)
            .ok_or(Error::Cancelled)?;
        if task.lease != root.lease
            || task.assigned != Some(root.agent)
            || task.completion.is_some()
        {
            return Err(Error::Cancelled);
        }
        let chain = self.snapshot.task_budget_chain(root.task)?;
        let mut output = output;
        for id in &chain {
            let task = &self.snapshot.tasks[id];
            if let Some(limit) = task.budget.max_output_tokens {
                let remaining = limit.saturating_sub(task.usage.output_tokens);
                if remaining == 0
                    || (retry
                        && output.is_some_and(|cap| cap as u64 > remaining))
                {
                    return Err(Error::TaskBudgetExceeded(
                        TaskBudgetDimension::OutputTokens,
                    ));
                }
                output = Some(
                    output
                        .unwrap_or(usize::MAX)
                        .min(usize::try_from(remaining).unwrap_or(usize::MAX)),
                );
            }
        }
        let changes = chain
            .into_iter()
            .map(|id| {
                let task = &self.snapshot.tasks[&id];
                let budget = &task.budget;
                let usage = &task.usage;
                Ok((
                    id,
                    TaskUsage {
                        model_requests: add(
                            usage.model_requests,
                            1,
                            budget.max_model_requests,
                            TaskBudgetDimension::ModelRequests,
                        )?,
                        input_tokens: add(
                            usage.input_tokens,
                            input,
                            budget.max_input_tokens,
                            TaskBudgetDimension::InputTokens,
                        )?,
                        output_tokens: add(
                            usage.output_tokens,
                            output.unwrap_or(0) as u64,
                            budget.max_output_tokens,
                            TaskBudgetDimension::OutputTokens,
                        )?,
                        tool_calls: usage.tool_calls,
                    },
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        for (id, usage) in changes {
            let task = self.snapshot.tasks.get_mut(&id).unwrap();
            task.usage = usage;
            task.revision += 1;
        }
        self.publish(EventKind::Changed);
        Ok(output)
    }

    /// 每个工具调用仅在 Worker 批次入口计数一次，批准重查共用原预留。
    pub(crate) fn admit_task_tool(&mut self, run: Id) -> Result<()> {
        let execution = self.snapshot.runs.get(&run).ok_or(Error::Cancelled)?;
        if execution.lease
            != self
                .snapshot
                .execution(execution.task)
                .ok_or(Error::Cancelled)?
                .lease
        {
            return Err(Error::Cancelled);
        }
        let mut owner = run;
        while let Some(domain) = self.snapshot.subagents.get(&owner) {
            let Some(parent) = domain.parent_run else {
                break;
            };
            owner = parent;
        }
        let root = self.snapshot.runs.get(&owner).ok_or(Error::Cancelled)?;
        if !matches!(root.subject, ExecutionSubject::Task(_)) {
            return Ok(());
        }
        let task = self
            .snapshot
            .tasks
            .get(&root.task)
            .ok_or(Error::Cancelled)?;
        if task.lease != root.lease || task.completion.is_some() {
            return Err(Error::Cancelled);
        }
        let changes = self
            .snapshot
            .task_budget_chain(root.task)?
            .into_iter()
            .map(|id| {
                let task = &self.snapshot.tasks[&id];
                add(
                    task.usage.tool_calls,
                    1,
                    task.budget.max_tool_calls,
                    TaskBudgetDimension::ToolCalls,
                )
                .map(|count| (id, count))
            })
            .collect::<Result<Vec<_>>>()?;
        for (id, count) in changes {
            let task = self.snapshot.tasks.get_mut(&id).unwrap();
            task.usage.tool_calls = count;
            task.revision += 1;
        }
        self.publish(EventKind::Changed);
        Ok(())
    }
}
