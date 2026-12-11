//! 内部执行域的配置和可观察事实。
use crate::*;
use serde::{Deserialize, Serialize};
/// 严格的内部任务限制，零值在启动边界拒绝。
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[schemars(rename = "SubagentSettings")]
pub struct Settings {
    /// 每个根 Run 累计接受的内部任务上限，包含已结束任务。
    #[schemars(range(min = 1, max = 1024))]
    pub max_tasks: usize,
    /// 所有父 Run 共享的子任务并发上限。
    #[schemars(range(min = 1, max = 64))]
    pub max_concurrent: usize,
    /// 从全局 Run 为零开始计算的嵌套上限。
    #[schemars(range(min = 1, max = 16))]
    pub max_depth: usize,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            max_tasks: 32,
            max_concurrent: 4,
            max_depth: 4,
        }
    }
}
/// 可检视的内部执行域；全局调度只覆盖显式任务，恢复只保留事实。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Domain {
    /// btw 只读上限由执行层永久收紧。
    #[serde(default)]
    pub read_only: bool,
    /// btw 创建时冻结的父来源；与子会话同 ordinal 对应。
    #[serde(default)]
    pub parent_sources: Vec<SourceRef>,
    /// 当前域的模型轮次数上限；子域只能收紧。
    pub max_steps: Option<usize>,
    /// 拥有该域的精确父 Run；空闲会话旁路独立运行。
    pub parent_run: Option<Id>,
    /// 可信旁路绑定的会话主体；旧快照沿父 Run 解析。
    #[serde(default)]
    pub owner_agent: Option<Id>,
    /// 旁路创建时固定的源会话，保留清理会话后的来源身份。
    #[serde(default)]
    pub owner_session: Option<Id>,
    /// 独立子 Run。
    pub run: Id,
    /// 独立任务。
    pub task: Id,
    /// 子主体不进入全局 agents 目录。
    pub agent: Agent,
    /// 从父级累加的嵌套深度。
    pub depth: usize,
    /// 已等待资源真实排空。
    pub drained: bool,
}
impl Snapshot {
    /// 全局或内部主体的统一只读身份解析；不会扩大全局目录。
    pub fn subject(&self, id: Id) -> Option<&Agent> {
        self.agents
            .get(&id)
            .or_else(|| self.retired_agents.get(&id))
            .or_else(|| {
                self.subagents
                    .values()
                    .find(|domain| domain.agent.id == id)
                    .map(|domain| &domain.agent)
            })
    }
}
