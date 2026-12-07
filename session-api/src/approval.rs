//! 可信用户的批准偏好与来源记录。
use crate::Id;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
/// 自动批准的可信用户配置范围，不扩大角色和任务能力
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "agent", deny_unknown_fields)]
pub enum ApprovalScope {
    /// 工作区默认策略
    Workspace,
    /// 某个 Agent 的局部策略
    Agent(Id),
}
/// 范围内的批准偏好，缺失局部 yolo 时继承工作区设置
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ApprovalSettings {
    /// None 继承外层，Some 显式覆盖
    pub yolo: Option<bool>,
    /// 精确工具名和参数 JSON 正则规则
    pub rules: Vec<ApprovalRule>,
    /// 统一字段策略；旧rules保持整份JSON正则语义。
    pub permissions: Vec<crate::permission::Rule>,
}
/// 由可信用户配置的自动批准规则，正则在策略更新时编译
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalRule {
    /// 单调分配的规则 ID
    pub id: Id,
    /// 精确工具名
    pub tool: String,
    /// 匹配序列化参数 JSON 的有界正则
    pub pattern: String,
}
/// 持久化的工作区与逐 agent 批准策略
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ApprovalPolicy {
    /// 工作区默认规则
    pub workspace: ApprovalSettings,
    /// 权限变更单调修订，旧检查点缺省为0。
    pub revision: u64,
    /// 所有工具检查的脱敏记录，保留最近4096条。
    pub audit: Vec<crate::permission::Audit>,
    /// 按 Agent ID 的局部覆盖
    pub agents: BTreeMap<Id, ApprovalSettings>,
}
/// 工具执行实际使用的自动批准来源，人工回答不以此伪造
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum ApprovalSource {
    /// 类型化字段策略批准，绑定实时修订及脱敏来源。
    Policy {
        /// 配置来源。
        source: String,
        /// 命中规则ID。
        rule: Option<String>,
        /// 决策时权限修订。
        revision: u64,
    },
    /// 范围 YOLO 批准
    Yolo {
        /// 生效配置范围
        scope: ApprovalScope,
    },
    /// 精确规则批准
    Rule {
        /// 生效配置范围
        scope: ApprovalScope,
        /// 命中的规则 ID
        id: Id,
    },
}
impl ApprovalPolicy {
    /// 读取指定 scope 的配置；尚未创建的局部范围为 None
    pub fn settings(&self, scope: &ApprovalScope) -> Option<&ApprovalSettings> {
        match scope {
            ApprovalScope::Workspace => Some(&self.workspace),
            ApprovalScope::Agent(id) => self.agents.get(id),
        }
    }
    pub fn settings_mut(
        &mut self,
        scope: &ApprovalScope,
    ) -> &mut ApprovalSettings {
        match scope {
            ApprovalScope::Workspace => &mut self.workspace,
            ApprovalScope::Agent(id) => self.agents.entry(*id).or_default(),
        }
    }
    /// 解析 agent 的局部/工作区 YOLO 值，未配置时默认 false
    pub fn yolo(&self, agent: Id) -> bool {
        self.agents
            .get(&agent)
            .and_then(|s| s.yolo)
            .or(self.workspace.yolo)
            .unwrap_or(false)
    }
    /// 返回工作区与 agent 局部规则总数，不表示规则当前一定匹配
    pub fn rule_count(&self, agent: Id) -> usize {
        self.workspace.rules.len()
            + self.agents.get(&agent).map_or(0, |s| s.rules.len())
    }
}

impl ApprovalScope {
    /// 固定作用域说明。
    pub fn label(&self) -> String {
        match self {
            Self::Workspace => "整个工作区".into(),
            Self::Agent(id) => format!("agent #{id}"),
        }
    }
}
