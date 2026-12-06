//! 显式任务的开始门控、拆分关系与版本化审查事实。
use crate::*;
use composition_compat::{ComponentValue, PortableValue};
use serde::{Deserialize, Serialize};

/// 与 Task 字面构造独立的持久扩展。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[serde(default)]
#[derive(Default)]
#[component_value(name = "agent.task_metadata", version = 1)]
pub struct TaskMetadata {
    /// 模型创建者，用于后续创建、分配、开始的归属校验。
    #[serde(default)]
    pub creator: Option<Id>,
    /// 显式开始许可；旧存档缺失扩展时沿用原调度语义。
    pub started: bool,
    /// 父级暂停门控，子任务保留自身状态。
    pub paused: bool,
    /// 等价拆分父节点，与委派 parent 分开保存。
    pub split_parent: Option<Id>,
    /// 拆分发布的全部直接子节点。
    pub split_children: Vec<Id>,
    /// 每个子节点承担的覆盖说明。
    pub coverage: String,
    /// 拆分前冻结的整体义务。
    pub shadow: Option<TaskShadow>,
    /// 已完成子图后的整合阶段。
    pub integrating: bool,
    /// 当前成果版本，以完成 lease 定位。
    pub artifact: Option<u64>,
    /// 各次人工与自动审查事实。
    pub reviews: Vec<TaskReview>,
    /// 当前独立审查任务。
    pub review_task: Option<Id>,
    /// 本任务承担的审查绑定；审查任务禁止递归审查。
    pub review_of: Option<ReviewBinding>,
    /// 排空前已持久确认的结构化结论。
    pub verdict: Option<ReviewVerdict>,
    /// 审查能力、预算与运行故障的显式原因。
    pub review_blocked: Option<String>,
    /// 明确退出事实，恢复时保留。
    pub stop: Option<TaskStop>,
}

/// 原任务整体目标与累计预算基线。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.task_shadow", version = 1)]
pub struct TaskShadow {
    /// 拆分时的原执行者。
    pub executor: Option<Id>,
    /// 拆分时的工具授权约束。
    pub authority: Option<Vec<String>>,
    /// 拆分时的权限天花板。
    pub ceiling: Option<Role>,
    /// 原有交接边界，整体审查应保持这些限制。
    #[serde(default)]
    pub handoff_ceilings: Vec<TaskCeiling>,
    /// 原目标。
    pub title: String,
    /// 原验收条件。
    pub acceptance: String,
    /// 原预算。
    pub budget: TaskBudget,
    /// 拆分时已使用预算。
    pub usage: TaskUsage,
    /// 原前置依赖。
    pub dependencies: Vec<Id>,
}

/// 带原始来源身份的冻结权限约束。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.task_ceiling", version = 1)]
pub struct TaskCeiling {
    /// 原约束来源。
    pub source: Id,
    /// 原权限边界。
    pub role: Role,
}

/// 单次审查的真实成果与身份绑定。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.task_review_binding", version = 1)]
pub struct ReviewBinding {
    /// 被审查任务。
    pub task: Id,
    /// 被审查成果租约。
    pub artifact: u64,
    /// 实际执行者，防止自审。
    pub executor: Id,
}

/// 结构化审查结论。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.task_review_verdict", version = 1)]
pub struct ReviewVerdict {
    /// 是否通过。
    pub accepted: bool,
    /// 审查依据。
    pub reason: String,
}

/// 可追溯审查记录。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.task_review", version = 1)]
pub struct TaskReview {
    /// 自动审查标记。
    pub automatic: bool,
    /// 可信用户为 None；自动审查保存独立 Agent。
    pub reviewer: Option<Id>,
    /// 自动审查对应的真实 Run。
    pub run: Option<Id>,
    /// 被审成果版本。
    pub artifact: u64,
    /// 结构化结论。
    pub verdict: ReviewVerdict,
}

/// 明确停止分类。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.task_stop", version = 1)]
pub struct TaskStop {
    /// 可恢复的阻塞；false 表示失败。
    pub blocked: bool,
    /// 具体原因。
    pub reason: String,
    /// 成果及副作用依据。
    pub evidence: String,
    /// 真实提交 Run，可信用户命令为 None。
    pub run: Option<Id>,
    /// 退出时的租约。
    pub lease: u64,
}

/// 拆分草稿，依赖用同一批次的零基索引。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.task_split_node", version = 1)]
#[serde(deny_unknown_fields)]
pub struct TaskSplitNode {
    /// 子目标。
    pub title: String,
    /// 子验收。
    pub acceptance: String,
    /// 对原目标的覆盖说明，必填。
    pub coverage: String,
    /// 批次内前置节点索引。
    pub dependencies: Vec<usize>,
    /// 可选执行者，省略继承原执行者。
    pub agent: Option<Id>,
}

/// Worker 私有退出能力参数，宿主固定真实主体与租约。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.task_exit", version = 1)]
pub enum TaskExit {
    /// 执行完成。
    Complete(String),
    /// 明确停止。
    Stop {
        /// true 表示可恢复阻塞，false 表示本次任务失败。
        blocked: bool,
        /// 当前执行无法继续推进的具体原因。
        reason: String,
        /// 已有成果与副作用的依据；随真实提交 Run 和租约保存。
        evidence: String,
    },
    /// 独立审查结论。
    Review(ReviewVerdict),
}

impl Snapshot {
    /// 获取任务生命周期扩展，旧存档可以没有对应扩展。
    pub fn task_metadata(&self, id: Id) -> Option<&TaskMetadata> {
        self.task_metadata.get(&id)
    }

    /// 委派、拆分与审查共用累计预算，最近主体排在首位。
    pub(crate) fn task_budget_chain(&self, id: Id) -> Result<Vec<Id>> {
        self.task_ancestry(id, true)
    }

    /// 调度屏障只沿等价拆分与审查关系传播。
    pub(crate) fn task_scope_chain(&self, id: Id) -> Result<Vec<Id>> {
        self.task_ancestry(id, false)
    }

    fn task_ancestry(
        &self,
        id: Id,
        include_delegation: bool,
    ) -> Result<Vec<Id>> {
        let mut chain = Vec::new();
        let mut next = Some(id);
        while let Some(id) = next {
            if chain.contains(&id) || !self.tasks.contains_key(&id) {
                return Err(Error::InvalidTransition(
                    "任务预算关系损坏".into(),
                ));
            }
            chain.push(id);
            next = self
                .task_metadata(id)
                .and_then(|metadata| {
                    metadata
                        .review_of
                        .as_ref()
                        .map(|review| review.task)
                        .or(metadata.split_parent)
                })
                .or_else(|| {
                    include_delegation
                        .then_some(self.tasks[&id].parent)
                        .flatten()
                });
        }
        Ok(chain)
    }

    /// 准入检查逐层继承暂停与前置依赖；原节点等待全部子图验收。
    pub fn task_ready(&self, id: Id) -> bool {
        let Ok(chain) = self.task_scope_chain(id) else {
            return false;
        };
        chain.iter().all(|ancestor| {
            let task = &self.tasks[ancestor];
            let metadata = self.task_metadata(*ancestor);
            let review_enabled = *ancestor != id
                || metadata.is_none_or(|m| {
                    m.review_of.as_ref().is_none_or(|binding| {
                        self.tasks.get(&binding.task).is_some_and(|target| {
                            target.state == TaskState::AwaitingReview
                                && target.lease == binding.artifact
                                && (target.assigned.is_some_and(|agent| {
                                    self.approval.yolo(agent)
                                }) || self.collaboration.tasks.iter().any(
                                    |link| {
                                        link.task == binding.task
                                            && link.reviewer.is_some()
                                            && link.reviewer == task.assigned
                                            && self
                                                .collaboration
                                                .group(link.group)
                                                .is_ok_and(|group| {
                                                    group.members.iter().any(
                                                        |member| {
                                                            Some(member.agent)
                                                                == link.reviewer
                                                                && member
                                                                    .effective()
                                                        },
                                                    )
                                                })
                                    },
                                ))
                        })
                    })
                });
            let gate = metadata.is_none_or(|m| !m.paused && m.stop.is_none())
                && !matches!(
                    task.state,
                    TaskState::Paused | TaskState::Pausing
                );
            let ancestor_alive = *ancestor == id
                || !matches!(
                    task.state,
                    TaskState::Cancelled
                        | TaskState::Failed
                        | TaskState::Interrupted
                );
            let drained = *ancestor == id
                || task.attempts.iter().all(|run| {
                    self.runs.get(run).is_some_and(|run| {
                        matches!(
                            run.state,
                            RunState::Completed
                                | RunState::Failed
                                | RunState::Cancelled
                                | RunState::Interrupted
                        )
                    })
                });
            let started = *ancestor != id || metadata.is_none_or(|m| m.started);
            let children = *ancestor != id
                || metadata.is_none_or(|m| {
                    m.split_children.iter().all(|child| {
                        self.tasks
                            .get(child)
                            .is_some_and(|t| t.state == TaskState::Completed)
                    })
                });
            gate && drained
                && ancestor_alive
                && started
                && review_enabled
                && children
                && task.dependencies.iter().all(|dep| {
                    self.tasks
                        .get(dep)
                        .is_some_and(|t| t.state == TaskState::Completed)
                })
        })
    }

    /// 整合与整体审查共用真实子图成果、覆盖及审查记录。
    pub(crate) fn task_split_evidence(&self, id: Id) -> String {
        let mut evidence = String::new();
        let mut pending = self
            .task_metadata(id)
            .map(|m| m.split_children.clone())
            .unwrap_or_default();
        let mut seen = std::collections::BTreeSet::new();
        while let Some(child) = pending.pop() {
            if !seen.insert(child) {
                continue;
            }
            let Some(task) = self.tasks.get(&child) else {
                continue;
            };
            let metadata = self.task_metadata(child);
            evidence.push_str(&format!(
                "\n子任务 {child}：{}\n验收：{}\n覆盖：{}\n\
                 成果：{:?}\n执行结果：{:?}\n审查证据：{:?}\n",
                task.title,
                task.acceptance,
                metadata.map(|m| m.coverage.as_str()).unwrap_or_default(),
                task.completion,
                task.result,
                metadata.map(|m| &m.reviews),
            ));
            if let Some(metadata) = metadata {
                pending.extend(&metadata.split_children);
            }
        }
        evidence
    }
}
