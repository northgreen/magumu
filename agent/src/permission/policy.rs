//! 单写者持有编译规则；派生索引与Journal状态使用同一修订。
use super::*;
use crate::{ApprovalPolicy, ApprovalScope, Error, Result, ToolCall, ToolSpec};
use serde_json::json;
use std::{collections::BTreeMap, path::Path};

/// 权限组件的派生匹配索引，不持有独立可写状态。
pub(crate) struct PolicyMatcher {
    workspace: CompiledRules,
    agents: BTreeMap<Id, CompiledRules>,
    user: CompiledRules,
    defaults: std::cell::RefCell<BTreeMap<(String, u64), CompiledRules>>,
}
impl PolicyMatcher {
    pub(crate) fn compile(policy: &ApprovalPolicy, user: &[Rule]) -> Result<Self> {
        Ok(Self {
            workspace: CompiledRules::compile(&policy.workspace.permissions)?,
            agents: policy
                .agents
                .iter()
                .map(|(id, settings)| Ok((*id, CompiledRules::compile(&settings.permissions)?)))
                .collect::<Result<_>>()?,
            user: CompiledRules::compile(user)?,
            defaults: Default::default(),
        })
    }
    fn decide(
        &self,
        agent: Id,
        spec: &ToolSpec,
        input: &serde_json::Value,
        root: &Path,
        revision: u64,
    ) -> Result<Option<Decision>> {
        for (source, rules) in [
            ("agent", self.agents.get(&agent)),
            ("workspace", Some(&self.workspace)),
            ("user", Some(&self.user)),
        ] {
            if let Some(matched) = rules
                .map(|r| r.matches(&spec.name, input, root))
                .transpose()?
                .flatten()
            {
                return Ok(Some(if matched.denied {
                    Decision::Deny(PermissionDenied {
                        kind: DenialKind::FieldRule,
                        revision,
                        rule: Some(matched.id),
                        source: source.into(),
                    })
                } else {
                    Decision::Allow {
                        source: source.into(),
                        rule: Some(matched.id),
                    }
                }));
            }
        }
        if let Some(rules) = &spec.default_policy {
            let key = (spec.name.clone(), spec.generation);
            let mut cache = self.defaults.borrow_mut();
            if !cache.contains_key(&key) {
                cache.retain(|(name, _), _| name != &spec.name);
                if cache.len() >= 128 {
                    cache.pop_first();
                }
                cache.insert(key.clone(), CompiledRules::compile(rules)?);
            }
            if let Some(matched) = cache[&key].matches(&spec.name, input, root)? {
                return Ok(Some(if matched.denied {
                    Decision::Deny(PermissionDenied {
                        kind: DenialKind::FieldRule,
                        revision,
                        rule: Some(matched.id),
                        source: "tool".into(),
                    })
                } else {
                    Decision::Allow {
                        source: "tool".into(),
                        rule: Some(matched.id),
                    }
                }));
            }
        }
        Ok(None)
    }
}
impl crate::coordinator::Engine {
    /// 确认要求属于当前主体及任务上限，不能由子角色的免确认设置覆盖。
    pub(crate) fn confirmation_required(&self, run: Id, spec: &ToolSpec) -> Result<bool> {
        if matches!(
            spec.permission,
            crate::Permission::Execute | crate::Permission::Manage
        ) || matches!(
            spec.name.as_str(),
            "component.load"
                | "component.retire"
                | "agent.create"
                | "agent.delegate"
                | "agent.handoff"
        ) {
            return Ok(true);
        }
        if spec.permission != crate::Permission::Write {
            return Ok(false);
        }
        let owner = self.snapshot.runs.get(&run).ok_or(Error::Cancelled)?;
        let subject = self.snapshot.subject(owner.agent).ok_or(Error::Cancelled)?;
        if self.snapshot.roles[&subject.role].confirm_write {
            return Ok(true);
        }
        let mut current = Some(owner.task);
        while let Some(id) = current {
            let task = self.snapshot.tasks.get(&id).ok_or(Error::Cancelled)?;
            if task.ceiling.as_ref().is_some_and(|role| role.confirm_write) {
                return Ok(true);
            }
            if let Some(agent) = task.assigned {
                let subject = self.snapshot.subject(agent).ok_or(Error::Cancelled)?;
                if self.snapshot.roles[&subject.role].confirm_write {
                    return Ok(true);
                }
            }
            current = task.parent;
        }
        Ok(false)
    }

    /// 每个需要确认的域各自满足自动授权；子域 YOLO 不能代替祖先授权。
    pub(crate) fn automatic_permission_source(
        &self,
        run: Id,
        spec: &ToolSpec,
        call: &ToolCall,
    ) -> Result<Option<crate::ApprovalSource>> {
        let root = &self
            .snapshot
            .subject(self.snapshot.runs.get(&run).ok_or(Error::Cancelled)?.agent)
            .ok_or(Error::Cancelled)?
            .workspace;
        let mut current = run;
        let mut source = None;
        loop {
            let owner = self.snapshot.runs.get(&current).ok_or(Error::Cancelled)?;
            let input = json!({
                "arguments": call.arguments,
                "workspace": root.to_str(),
                "agent": owner.agent,
                "task": owner.task,
                "run": current,
                "tool": spec.name,
                "generation": spec.generation,
                "permission": spec.permission,
            });
            match self.permission_matcher.decide(
                owner.agent,
                spec,
                &input,
                root,
                self.snapshot.approval.revision,
            )? {
                Some(Decision::Deny(_)) => return Ok(None),
                Some(Decision::Allow { .. }) => {}
                _ if self.confirmation_required(current, spec)? => {
                    let Some(grant) =
                        self.automatic_source(owner.agent, &spec.name, &call.arguments)
                    else {
                        return Ok(None);
                    };
                    source.get_or_insert(grant);
                }
                _ => {}
            }
            let Some(domain) = self.snapshot.subagents.get(&current) else {
                return Ok(source);
            };
            current = domain.parent_run;
        }
    }

    /// 仅解释当前调用主体的字段策略；复用正式匹配器，保持审计状态只读。
    pub(crate) fn explain_field_policy(
        &self,
        agent: Id,
        task: Id,
        run: Id,
        spec: &ToolSpec,
        arguments: &serde_json::Value,
    ) -> Result<Option<Decision>> {
        let root = &self
            .snapshot
            .subject(agent)
            .ok_or(Error::Cancelled)?
            .workspace;
        let input = json!({
            "arguments": arguments, "workspace": root.to_str(),
            "agent": agent, "task": task, "run": run,
            "tool": spec.name, "generation": spec.generation,
            "permission": spec.permission,
        });
        self.permission_matcher
            .decide(agent, spec, &input, root, self.snapshot.approval.revision)
    }
    pub(crate) fn check_permission_path(
        &self,
        run: Id,
        spec: &ToolSpec,
        call: &ToolCall,
    ) -> Result<()> {
        if !matches!(
            spec.name.as_str(),
            "fs.read" | "fs.list" | "fs.search" | "fs.patch"
        ) {
            return Ok(());
        }
        let agent = self.snapshot.runs.get(&run).ok_or(Error::Cancelled)?.agent;
        let root = &self
            .snapshot
            .subject(agent)
            .ok_or(Error::Cancelled)?
            .workspace;
        let path = call.arguments["path"]
            .as_str()
            .ok_or_else(|| Error::InvalidArguments("path".into()))?;
        crate::workspace::resolve(root, path, true)
            .map(|_| ())
            .map_err(|error| match error {
                Error::PermissionDenied(_) => PermissionDenied::error(
                    DenialKind::HardBoundary,
                    self.snapshot.approval.revision,
                ),
                other => other,
            })
    }
    pub(crate) fn audit_permission_approval(
        &mut self,
        run: Id,
        call: &str,
        source: &str,
        rule: Option<String>,
    ) {
        if let Some(audit) = self
            .snapshot
            .approval
            .audit
            .iter_mut()
            .rev()
            .find(|audit| audit.run == run && audit.call == call)
        {
            audit.decision = "allow".into();
            audit.source = source.into();
            audit.rule = rule;
        }
    }
    /// 异步准备结束的发布边界只复核，不重放特殊工具实现。
    pub(crate) fn recheck_permission(
        &mut self,
        run: Id,
        spec: &ToolSpec,
        call: &ToolCall,
    ) -> Result<()> {
        self.check_tool_authority(run, spec)?;
        match self.permission_decision(run, spec, call, true)? {
            Decision::Deny(denial) => Err(Error::PermissionRejected(denial)),
            Decision::Allow { .. } => Ok(()),
            Decision::Ask => {
                if self.auto_grants.contains_key(&(run, call.id.clone()))
                    && self.automatic_permission_source(run, spec, call)?.is_none()
                {
                    return Err(PermissionDenied::error(
                        DenialKind::Stale,
                        self.snapshot.approval.revision,
                    ));
                }
                Ok(())
            }
        }
    }
    pub(crate) fn audit_permission_failure(
        &mut self,
        run: Id,
        spec: &ToolSpec,
        call: &ToolCall,
        error: &Error,
    ) {
        let Some(owner) = self.snapshot.runs.get(&run) else {
            return;
        };
        let (source, rule) = match error {
            Error::PermissionRejected(denial) => {
                (denial.source.label().into(), denial.rule.clone())
            }
            _ => ("hard".into(), None),
        };
        let audit = &mut self.snapshot.approval.audit;
        if audit.len() >= 4096 {
            audit.remove(0);
        }
        audit.push(Audit {
            agent: owner.agent,
            run,
            call: call.id.clone(),
            tool: spec.name.clone(),
            permission: spec.permission.clone(),
            revision: self.snapshot.approval.revision,
            decision: "deny".into(),
            source,
            rule,
        });
        self.publish(crate::EventKind::Changed);
    }
    pub(crate) fn permission_decision(
        &mut self,
        run: Id,
        spec: &ToolSpec,
        call: &ToolCall,
        needs_confirmation: bool,
    ) -> Result<Decision> {
        let owner = self.snapshot.runs.get(&run).ok_or(Error::Cancelled)?;
        let (agent, task) = (owner.agent, owner.task);
        let root = self
            .snapshot
            .subject(agent)
            .ok_or(Error::Cancelled)?
            .workspace
            .clone();
        let mut decision =
            self.review_permission((agent, task, run), &root, spec, call, needs_confirmation)?;
        if matches!(decision, Decision::Deny(_)) {
            return Ok(decision);
        }
        let mut current = run;
        while let Some(domain) = self.snapshot.subagents.get(&current) {
            let parent = &self.snapshot.runs[&domain.parent_run];
            let (id, agent, task) = (parent.id, parent.agent, parent.task);
            let parent_confirmation = self.confirmation_required(id, spec)?;
            let inherited =
                self.review_permission((agent, task, id), &root, spec, call, parent_confirmation)?;
            if matches!(inherited, Decision::Deny(_)) {
                return Ok(inherited);
            }
            if matches!(inherited, Decision::Ask) {
                decision = inherited;
            }
            current = id;
        }
        Ok(decision)
    }
    pub(crate) fn review_permission(
        &mut self,
        identity: (Id, Id, Id),
        root: &Path,
        spec: &ToolSpec,
        call: &ToolCall,
        needs_confirmation: bool,
    ) -> Result<Decision> {
        let (agent, task, run) = identity;
        let revision = self.snapshot.approval.revision;
        let input = json!({
            "arguments": call.arguments,
            "workspace": root.to_str(),
            "agent": agent,
            "task": task,
            "run": run,
            "tool": spec.name,
            "generation": spec.generation,
            "permission": spec.permission,
        });
        let decision = match self
            .permission_matcher
            .decide(agent, spec, &input, root, revision)?
        {
            Some(decision) => decision,
            None if !needs_confirmation => Decision::Allow {
                source: "default".into(),
                rule: None,
            },
            None => Decision::Ask,
        };
        let (state, source, rule) = match &decision {
            Decision::Allow { source, rule } => ("allow", source.clone(), rule.clone()),
            Decision::Deny(denied) => ("deny", denied.source.label().into(), denied.rule.clone()),
            Decision::Ask => ("ask", "default".into(), None),
        };
        let audit = &mut self.snapshot.approval.audit;
        if audit.len() >= 4096 {
            audit.remove(0);
        }
        audit.push(Audit {
            agent,
            run,
            call: call.id.clone(),
            tool: spec.name.clone(),
            permission: spec.permission.clone(),
            revision,
            decision: state.into(),
            source,
            rule,
        });
        self.publish(crate::EventKind::Changed);
        Ok(decision)
    }
    pub(crate) fn replace_permissions(
        &mut self,
        scope: ApprovalScope,
        rules: Vec<Rule>,
    ) -> Result<Id> {
        self.check_approval_revision()?;
        CompiledRules::compile(&rules)?;
        if let ApprovalScope::Agent(id) = scope
            && !self.snapshot.agents.contains_key(&id)
        {
            return Err(Error::Unknown("权限范围agent".into()));
        }
        self.snapshot.approval.settings_mut(&scope).permissions = rules;
        self.refresh_approval_policy()?;
        Ok(0)
    }
}
