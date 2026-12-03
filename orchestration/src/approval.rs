//! 自动批准只替代人工确认；角色、任务租约和工具代次仍由实时授权检查
#[cfg(test)]
#[path = "approval_regressions.rs"]
pub(crate) mod regressions;
#[cfg(test)]
#[path = "approval_tests.rs"]
mod tests;
use crate::*;
use regex::{Regex, RegexBuilder};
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
    pub(crate) fn settings_mut(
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
pub(crate) fn compile_rule(tool: &str, pattern: &str) -> Result<Regex> {
    if tool.is_empty()
        || tool.len() > 128
        || !tool
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        || pattern.is_empty()
        || pattern.len() > 4096
    {
        return Err(Error::InvalidArguments(
            "自动授权需要精确工具名和1至4096字节正则".into(),
        ));
    }
    RegexBuilder::new(pattern)
        .size_limit(1_048_576)
        .dfa_size_limit(1_048_576)
        .build()
        .map_err(|_| Error::InvalidArguments("无效或过于复杂的授权正则".into()))
}
#[derive(Default)]
pub(crate) struct ApprovalMatcher(BTreeMap<Id, Regex>);
impl ApprovalMatcher {
    pub fn compile(
        policy: &ApprovalPolicy,
        agents: &BTreeMap<Id, Agent>,
    ) -> Result<Self> {
        let mut output = Self::default();
        for settings in
            std::iter::once(&policy.workspace).chain(policy.agents.values())
        {
            if settings.rules.len() > 128 {
                return Err(Error::Configuration(
                    "每个范围最多128条自动授权规则".into(),
                ));
            }
            for rule in &settings.rules {
                if rule.id == 0
                    || output
                        .0
                        .insert(
                            rule.id,
                            compile_rule(&rule.tool, &rule.pattern)?,
                        )
                        .is_some()
                {
                    return Err(Error::Configuration(
                        "自动授权规则ID重复或无效".into(),
                    ));
                }
            }
        }
        if policy.agents.keys().any(|id| !agents.contains_key(id)) {
            return Err(Error::Configuration(
                "授权策略引用不存在的agent".into(),
            ));
        }
        Ok(output)
    }
    fn source(
        &self,
        policy: &ApprovalPolicy,
        agent: Id,
        tool: &str,
        args: &serde_json::Value,
    ) -> Option<ApprovalSource> {
        if policy.yolo(agent) {
            let scope = if policy.agents.get(&agent).and_then(|s| s.yolo)
                == Some(true)
            {
                ApprovalScope::Agent(agent)
            } else {
                ApprovalScope::Workspace
            };
            return Some(ApprovalSource::Yolo { scope });
        }
        // 稳定紧凑JSON保留参数边界，绝不把program/args拼成shell字符串
        let input =
            serde_json::to_string(&crate::json_order::sorted(args)).ok()?;
        for (scope, settings) in [
            (ApprovalScope::Agent(agent), policy.agents.get(&agent)),
            (ApprovalScope::Workspace, Some(&policy.workspace)),
        ] {
            if let Some(settings) = settings {
                for rule in &settings.rules {
                    if rule.tool == tool
                        && self
                            .0
                            .get(&rule.id)
                            .is_some_and(|re| re.is_match(&input))
                    {
                        return Some(ApprovalSource::Rule {
                            scope,
                            id: rule.id,
                        });
                    }
                }
            }
        }
        None
    }
}
impl crate::coordinator::Engine {
    pub(crate) fn check_approval_revision(&self) -> Result<()> {
        self.snapshot
            .approval
            .revision
            .checked_add(1)
            .map(|_| ())
            .ok_or_else(|| Error::InvalidTransition("权限修订耗尽".into()))
    }
    fn check_approval_scope(&self, scope: &ApprovalScope) -> Result<()> {
        if let ApprovalScope::Agent(id) = scope
            && !self.snapshot.agents.contains_key(id)
        {
            return Err(Error::Unknown("授权范围agent不存在".into()));
        }
        Ok(())
    }
    pub(crate) fn set_yolo(
        &mut self,
        scope: ApprovalScope,
        enabled: bool,
    ) -> Result<Id> {
        self.check_approval_revision()?;
        self.check_approval_scope(&scope)?;
        // 工作区命令明确作用于所有agent；清除既有局部开关，保留各自正则规则
        if scope == ApprovalScope::Workspace {
            for settings in self.snapshot.approval.agents.values_mut() {
                settings.yolo = None;
            }
        }
        self.snapshot.approval.settings_mut(&scope).yolo = Some(enabled);
        self.snapshot.notices.push(format!(
            "YOLO {} · {}",
            if enabled { "开启" } else { "关闭" },
            scope.label()
        ));
        self.refresh_approval_policy()?;
        Ok(0)
    }
    pub(crate) fn add_approval_rule(
        &mut self,
        scope: ApprovalScope,
        tool: String,
        pattern: String,
    ) -> Result<Id> {
        self.check_approval_revision()?;
        self.check_approval_scope(&scope)?;
        compile_rule(&tool, &pattern)?;
        if self
            .snapshot
            .approval
            .settings(&scope)
            .is_some_and(|s| s.rules.len() >= 128)
        {
            return Err(Error::InvalidArguments(
                "每个范围最多128条自动授权规则".into(),
            ));
        }
        let id = self.id();
        self.snapshot
            .approval
            .settings_mut(&scope)
            .rules
            .push(ApprovalRule { id, tool, pattern });
        self.refresh_approval_policy()?;
        Ok(id)
    }
    pub(crate) fn remove_approval_rule(
        &mut self,
        scope: ApprovalScope,
        id: Option<Id>,
    ) -> Result<Id> {
        self.check_approval_revision()?;
        self.check_approval_scope(&scope)?;
        if let Some(id) = id
            && !self
                .snapshot
                .approval
                .settings(&scope)
                .is_some_and(|s| s.rules.iter().any(|r| r.id == id))
        {
            return Err(Error::Unknown("该范围内不存在此授权规则".into()));
        }
        self.snapshot
            .approval
            .settings_mut(&scope)
            .rules
            .retain(|r| id.is_some_and(|id| r.id != id));
        self.refresh_approval_policy()?;
        Ok(id.unwrap_or(0))
    }
    pub(crate) fn automatic_source(
        &self,
        agent: Id,
        tool: &str,
        args: &serde_json::Value,
    ) -> Option<ApprovalSource> {
        self.approval_matcher
            .source(&self.snapshot.approval, agent, tool, args)
    }
    pub(crate) fn refresh_approval_policy(&mut self) -> Result<()> {
        let revision =
            self.snapshot.approval.revision.checked_add(1).ok_or_else(
                || Error::InvalidTransition("权限修订耗尽".into()),
            )?;
        let permission_matcher = crate::permission::PolicyMatcher::compile(
            &self.snapshot.approval,
            &self.config.permissions,
        )?;
        let approval_matcher = ApprovalMatcher::compile(
            &self.snapshot.approval,
            &self.snapshot.agents,
        )?;
        self.snapshot.approval.revision = revision;
        self.cancel_btw_on_policy_change();
        self.permission_matcher = permission_matcher;
        self.approval_matcher = approval_matcher;
        self.publish(EventKind::Changed);
        // 已挂起的人工批准也可由新策略唤醒，但普通问题绝不能被自动回答
        let waiting = self
            .waiting_approvals
            .iter()
            .map(|(id, (spec, call))| (*id, spec.clone(), call.clone()))
            .collect::<Vec<_>>();
        for (id, spec, call) in waiting {
            if let Err(error) = self.refresh_pending_approval(id, &spec, &call)
            {
                // 新策略已发布：参数匹配失败属于本次调用，结束该等待。
                self.reject_pending_approval(id, error);
            }
        }
        self.publish(EventKind::Changed);
        Ok(())
    }

    fn reject_pending_approval(&mut self, id: Id, error: Error) {
        if let Some(sender) = self.answers.remove(&id) {
            self.confirm(sender, Err(error));
        }
        self.waiting_approvals.remove(&id);
        if let Some(interaction) = self.snapshot.interactions.get_mut(&id) {
            interaction.answer = Some("deny".into());
        }
    }

    fn refresh_pending_approval(
        &mut self,
        id: Id,
        spec: &ToolSpec,
        call: &ToolCall,
    ) -> Result<()> {
        let Some(interaction) = self.snapshot.interactions.get(&id) else {
            return Ok(());
        };
        let run = interaction.run;
        if interaction.expired
            || interaction.answer.is_some()
            || self
                .answers
                .get(&id)
                .is_none_or(|sender| sender.is_closed())
        {
            return Ok(());
        }
        self.check_tool_authority(run, spec)?;
        let decision = self.permission_decision(run, spec, call)?;
        if let crate::permission::Decision::Deny(denial) = decision {
            self.reject_pending_approval(id, Error::PermissionRejected(denial));
            return Ok(());
        }
        if let crate::permission::Decision::Allow { source, rule } = decision {
            self.answer(id, "allow".into())?;
            self.record_auto_grant(
                run,
                &call.id,
                &spec.name,
                ApprovalSource::Policy {
                    source,
                    rule,
                    revision: self.snapshot.approval.revision,
                },
            );
            return Ok(());
        }
        if let Some(source) =
            self.automatic_permission_source(run, spec, call)?
        {
            self.answer(id, "allow".into())?;
            self.record_auto_grant(run, &call.id, &spec.name, source);
        }
        Ok(())
    }
    pub(crate) fn record_auto_grant(
        &mut self,
        run: Id,
        call: &str,
        tool: &str,
        source: ApprovalSource,
    ) {
        if self.auto_grants.get(&(run, call.to_owned())) == Some(&source) {
            return;
        }
        self.auto_grants
            .insert((run, call.to_owned()), source.clone());
        self.snapshot.notices.push(format!(
            "自动批准 · Run #{run} · {tool} · {}",
            source.label()
        ));
        self.publish(EventKind::Changed);
        tracing::info!(
            event = "tool_auto_approved",
            run,
            rule = match source {
                ApprovalSource::Rule { id, .. } => id,
                _ => 0,
            },
            "策略自动批准；不记录参数或正则"
        );
    }
}
impl ApprovalScope {
    /// 返回可显示的范围标签，不参与身份校验或授权
    pub fn label(&self) -> String {
        match self {
            Self::Workspace => "整个工作区".into(),
            Self::Agent(id) => format!("agent #{id}"),
        }
    }
}
impl ApprovalSource {
    /// 返回批准来源说明，不用说明文本反解析规则或范围
    pub fn label(&self) -> String {
        match self {
            Self::Policy {
                source,
                rule,
                revision,
            } => {
                format!("字段策略 {rule:?} / {source} / revision {revision}")
            }
            Self::Yolo { scope } => format!("YOLO / {}", scope.label()),
            Self::Rule { scope, id } => {
                format!("正则规则 #{id} / {}", scope.label())
            }
        }
    }
}
