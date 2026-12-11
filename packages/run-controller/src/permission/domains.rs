//! 实时角色、父任务与冻结 ceiling 共用原 Policy，逐域求交。
use super::*;
use crate::{Error, Result, Role, ToolSpec, coordinator::Engine};
use std::borrow::Cow;
use std::path::Path;

/// 一个授权域；冻结上限只读取自身规则，保留原确认要求。
struct Domain<'a> {
    agent: Id,
    role: &'a Role,
    frozen: bool,
    context: Option<(Id, Option<Id>)>,
}

impl Engine {
    /// 显式任务及普通会话委派沿真实来源执行继承权限。
    pub(crate) fn permission_parent(&self, execution: Id) -> Option<Id> {
        self.snapshot
            .tasks
            .get(&execution)
            .and_then(|task| task.parent)
            .or_else(|| {
                self.snapshot
                    .task_metadata
                    .get(&execution)
                    .and_then(|metadata| metadata.delegated_from)
                    .and_then(|run| self.snapshot.runs.get(&run))
                    .map(|run| run.task)
            })
            .or_else(|| {
                self.snapshot
                    .subagents
                    .values()
                    .find(|domain| domain.task == execution)
                    .and_then(|domain| {
                        domain
                            .parent_run
                            .and_then(|parent| self.snapshot.runs.get(&parent))
                    })
                    .map(|run| run.task)
            })
    }

    fn permission_domains(
        &self,
        agent: Id,
        task: Id,
    ) -> Result<Vec<Domain<'_>>> {
        self.permission_domains_once(agent, task, &mut Default::default())
    }

    /// 同一主体和执行域只展开一次，保留各域原有确认上下文。
    fn permission_domains_once(
        &self,
        agent: Id,
        task: Id,
        visited: &mut std::collections::BTreeSet<(Id, Id)>,
    ) -> Result<Vec<Domain<'_>>> {
        if !visited.insert((agent, task)) {
            return Ok(Vec::new());
        }
        let subject = self.snapshot.subject(agent).ok_or(Error::Cancelled)?;
        let mut domains = vec![Domain {
            agent,
            role: self.role_of(&subject.role)?,
            frozen: false,
            context: None,
        }];
        if let Some(owner) = self
            .snapshot
            .subagents
            .values()
            .find(|domain| {
                domain.agent.id == agent && domain.parent_run.is_none()
            })
            .and_then(|domain| domain.owner_agent)
        {
            domains.extend(self.permission_domains_once(owner, task, visited)?);
        }
        if let Some(grant) = self.snapshot.created_agents.get(&agent) {
            if grant.creator >= agent {
                return Err(Error::PermissionDenied(
                    "创建授权链身份顺序失配".into(),
                ));
            }
            domains.push(Domain {
                agent: grant.creator,
                role: &grant.ceiling,
                frozen: true,
                context: Some((grant.source_execution, None)),
            });
            domains.extend(self.permission_domains_once(
                grant.creator,
                grant.source_execution,
                visited,
            )?);
        }
        let mut current = Some(task);
        while let Some(id) = current {
            if id != task && !visited.insert((agent, id)) {
                break;
            }
            if let Some(crate::collaboration::TaskLink {
                author: crate::collaboration::Principal::Agent { agent, run },
                ..
            }) = self
                .snapshot
                .collaboration
                .tasks
                .iter()
                .find(|link| link.task == id)
            {
                let source =
                    self.snapshot.runs.get(run).ok_or(Error::Cancelled)?;
                if source.agent != *agent || source.task >= id {
                    return Err(Error::PermissionDenied(
                        "群任务来源授权身份失配".into(),
                    ));
                }
                domains.extend(self.permission_domains_once(
                    *agent,
                    source.task,
                    visited,
                )?);
            }
            let task = self.snapshot.execution(id).ok_or(Error::Cancelled)?;
            let parent = self.permission_parent(id);
            for (run, role) in &task.handoff_ceilings {
                let owner =
                    self.snapshot.runs.get(run).ok_or(Error::Cancelled)?.agent;
                domains.push(Domain {
                    agent: owner,
                    role,
                    frozen: true,
                    context: Some((task.id, Some(*run))),
                });
                if owner != agent {
                    let subject =
                        self.snapshot.subject(owner).ok_or(Error::Cancelled)?;
                    domains.push(Domain {
                        agent: owner,
                        role: self.role_of(&subject.role)?,
                        frozen: false,
                        context: Some((task.id, Some(*run))),
                    });
                }
            }
            if let Some(role) = &task.ceiling {
                // 冻结父角色的确认沿委派父任务或内部子域的真实父 Run 查询。
                let owner = if let Some(parent) = parent {
                    self.snapshot
                        .execution(parent)
                        .and_then(|task| task.assigned)
                        .unwrap_or(agent)
                } else if let Some(domain) = task
                    .attempts
                    .iter()
                    .rev()
                    .find_map(|run| self.snapshot.subagents.get(run))
                {
                    domain
                        .owner_agent
                        .or_else(|| {
                            domain.parent_run.and_then(|parent| {
                                self.snapshot.runs.get(&parent).map(|r| r.agent)
                            })
                        })
                        .ok_or(Error::Cancelled)?
                } else {
                    agent
                };
                domains.push(Domain {
                    agent: owner,
                    role,
                    frozen: true,
                    context: None,
                });
            }
            if let Some(owner) = task.assigned.filter(|id| *id != agent) {
                let subject =
                    self.snapshot.subject(owner).ok_or(Error::Cancelled)?;
                let role = self.role_of(&subject.role)?;
                domains.push(Domain {
                    agent: owner,
                    role,
                    frozen: false,
                    context: Some((
                        task.id,
                        task.attempts
                            .iter()
                            .rev()
                            .find(|run| {
                                self.snapshot.runs.get(*run).is_some_and(
                                    |run| {
                                        run.agent == owner
                                            && run.lease == task.lease
                                    },
                                )
                            })
                            .copied(),
                    )),
                });
            }
            current = parent;
        }
        Ok(domains)
    }

    /// 每个域分别回退到自身确认要求；子域 Allow 无法消除祖先 Ask。
    pub(super) fn domain_decisions(
        &self,
        identity: (Id, Id),
        spec: &ToolSpec,
        input: &serde_json::Value,
        root: &Path,
    ) -> Result<Vec<(Id, Decision)>> {
        let revision = self.snapshot.approval.revision;
        self.permission_domains(identity.0, identity.1)?
            .into_iter()
            .map(|domain| {
                let input = domain_input(&domain, input);
                let decision = if domain.frozen {
                    self.permission_matcher.role_decision(
                        domain.role,
                        spec,
                        &input,
                        root,
                        revision,
                    )?
                } else {
                    self.permission_matcher.decide(
                        domain.agent,
                        domain.role,
                        spec,
                        &input,
                        root,
                        revision,
                    )?
                };
                let decision = decision.unwrap_or_else(|| {
                    if requires_confirmation(domain.role, spec) {
                        Decision::Ask
                    } else {
                        Decision::Allow {
                            source: "default".into(),
                            rule: None,
                        }
                    }
                });
                Ok((domain.agent, decision))
            })
            .collect()
    }

    pub(super) fn intersect_domain_decisions(
        &self,
        identity: (Id, Id),
        spec: &ToolSpec,
        input: &serde_json::Value,
        root: &Path,
    ) -> Result<Decision> {
        let mut result = Decision::Allow {
            source: "default".into(),
            rule: None,
        };
        for (_, decision) in
            self.domain_decisions(identity, spec, input, root)?
        {
            match decision {
                Decision::Deny(_) => return Ok(decision),
                Decision::Ask => result = Decision::Ask,
                Decision::Allow { ref source, .. }
                    if source != "default"
                        && !matches!(result, Decision::Ask) =>
                {
                    result = decision;
                }
                _ => {}
            }
        }
        Ok(result)
    }
}

/// 父域和交接域使用来源主体身份；委派 ceiling 检查实际子调用。
fn domain_input<'a>(
    domain: &Domain<'_>,
    input: &'a serde_json::Value,
) -> Cow<'a, serde_json::Value> {
    let Some((task, run)) = domain.context else {
        return Cow::Borrowed(input);
    };
    let mut input = input.clone();
    input["agent"] = domain.agent.into();
    input["task"] = task.into();
    if let Some(run) = run {
        input["run"] = run.into();
    } else {
        input
            .as_object_mut()
            .expect("trusted permission input")
            .remove("run");
    }
    Cow::Owned(input)
}

fn requires_confirmation(role: &Role, spec: &ToolSpec) -> bool {
    matches!(spec.permission, Permission::Execute | Permission::Manage)
        || (spec.permission == Permission::Write && role.confirm_write)
        || matches!(
            spec.name.as_str(),
            "component.load"
                | "component.retire"
                | "agent.create"
                | "agent.delegate"
                | "agent.handoff"
        )
}
