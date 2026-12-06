//! 角色自动参与的纯同步与来源维护。
use super::state::{invalid, validate_name};
use super::*;
use crate::Id;
use std::collections::BTreeSet;

fn validate_rules(rules: &[AutomaticRule]) -> Result<(), Failure> {
    let mut roles = BTreeSet::new();
    for rule in rules {
        validate_name(&rule.role)?;
        if rule.role.trim().is_empty() || !roles.insert(&rule.role) {
            return Err(invalid("自动规则角色须非空且唯一"));
        }
        for interest in &rule.interests {
            validate_name(interest)?;
        }
    }
    Ok(())
}

impl AutomaticSource {
    pub(super) fn agent(&self) -> Id {
        match self {
            Self::Managed { agent } | Self::Role { agent, .. } => *agent,
        }
    }
}

impl Group {
    /// 校验自动规则、成员来源与明确撤员记录的一致性。
    pub fn validate_automatic(&self) -> Result<(), Failure> {
        validate_rules(&self.automatic_rules)?;
        let mut exclusions = BTreeSet::new();
        if self
            .automatic_exclusions
            .iter()
            .any(|id| !exclusions.insert(*id))
        {
            return Err(invalid("自动参与排除身份重复"));
        }
        let mut sources = BTreeSet::new();
        for source in &self.automatic_sources {
            let role = match source {
                AutomaticSource::Managed { .. } => None,
                AutomaticSource::Role { role, .. } => {
                    if !self
                        .automatic_rules
                        .iter()
                        .any(|rule| rule.role == *role)
                    {
                        return Err(invalid("角色来源缺少对应自动规则"));
                    }
                    Some(role.as_str())
                }
            };
            if exclusions.contains(&source.agent())
                || !self.members.iter().any(|m| m.agent == source.agent())
                || !sources.insert((source.agent(), role))
            {
                return Err(invalid("自动来源须唯一、对应现有成员且未被排除"));
            }
        }
        let legacy = self.automatic_rules.is_empty()
            && self.automatic_sources.is_empty();
        for member in &self.members {
            let sourced = self
                .automatic_sources
                .iter()
                .any(|s| s.agent() == member.agent);
            if (member.automatic != sourced && !(legacy && member.automatic))
                || (exclusions.contains(&member.agent) && member.effective())
            {
                return Err(invalid("成员自动参与标志与来源或排除记录冲突"));
            }
        }
        Ok(())
    }

    pub(super) fn preserve_legacy_automatic(&mut self) {
        if !self.automatic_rules.is_empty()
            || !self.automatic_sources.is_empty()
        {
            return;
        }
        self.automatic_sources = self
            .members
            .iter()
            .filter(|m| m.automatic)
            .map(|m| AutomaticSource::Managed { agent: m.agent })
            .collect();
    }

    pub(super) fn refresh_automatic_members(&mut self) {
        for member in &mut self.members {
            member.automatic = self
                .automatic_sources
                .iter()
                .any(|source| source.agent() == member.agent);
        }
        for named in &mut self.member_groups {
            named.agents.retain(|agent| {
                self.members
                    .iter()
                    .any(|member| member.agent == *agent && member.effective())
            });
        }
    }

    fn reconcile_roles(&mut self, subjects: &[(Id, String)]) {
        let mut desired = Vec::new();
        for (agent, role) in subjects {
            if self.automatic_exclusions.contains(agent)
                || !self.automatic_rules.iter().any(|rule| rule.role == *role)
            {
                continue;
            }
            let source = AutomaticSource::Role {
                agent: *agent,
                role: role.clone(),
            };
            if !desired.contains(&source) {
                desired.push(source);
            }
            if !self.members.iter().any(|member| member.agent == *agent) {
                self.members.push(Member {
                    agent: *agent,
                    manager: false,
                    explicit: false,
                    automatic: true,
                    interests: Vec::new(),
                });
            }
        }
        self.automatic_sources.retain(|source| match source {
            AutomaticSource::Managed { .. } => true,
            AutomaticSource::Role { .. } => desired.contains(source),
        });
        for source in desired {
            if !self.automatic_sources.contains(&source) {
                self.automatic_sources.push(source);
            }
        }
        self.refresh_automatic_members();
    }

    pub(super) fn matches_interests(
        &self,
        member: &Member,
        text: &str,
    ) -> bool {
        if self.automatic_exclusions.contains(&member.agent)
            || !member.effective()
        {
            return false;
        }
        member
            .interests
            .iter()
            .any(|interest| text.contains(interest))
            || self.automatic_sources.iter().any(|source| {
                let AutomaticSource::Role { agent, role } = source else {
                    return false;
                };
                *agent == member.agent
                    && self.automatic_rules.iter().any(|rule| {
                        rule.role == *role
                            && rule
                                .interests
                                .iter()
                                .any(|word| text.contains(word))
                    })
            })
    }
}

fn revised(mut candidate: Group, current: &Group) -> Result<Group, Failure> {
    candidate.validate_automatic()?;
    if candidate != *current {
        candidate.revision = current
            .revision
            .checked_add(1)
            .ok_or_else(|| invalid("群组修订已耗尽"))?;
    }
    Ok(candidate)
}

impl State {
    /// 比较管理资格及修订，原子替换角色规则与当前匹配来源。
    pub fn set_automatic_roles(
        &mut self,
        group: Id,
        revision: u64,
        rules: Vec<AutomaticRule>,
        subjects: &[(Id, String)],
        principal: &Principal,
    ) -> Result<(), Failure> {
        let current = self.require_manager(group, principal)?;
        if current.revision != revision {
            return Err(Failure::Conflict {
                expected: revision,
                actual: current.revision,
            });
        }
        validate_rules(&rules)?;
        current.validate_automatic()?;
        let mut candidate = current.clone();
        candidate.preserve_legacy_automatic();
        candidate.automatic_rules = rules;
        candidate.reconcile_roles(subjects);
        let candidate = revised(candidate, current)?;
        *self.group_mut(group) = candidate;
        Ok(())
    }

    /// 全部群组预检成功后一次提交，仅返回实际发生变化的群身份。
    pub fn sync_automatic_roles(
        &mut self,
        subjects: &[(Id, String)],
    ) -> Result<Vec<Id>, Failure> {
        let mut candidates = self.groups.clone();
        let mut changed = Vec::new();
        for (candidate, current) in candidates.iter_mut().zip(&self.groups) {
            current.validate_automatic()?;
            candidate.preserve_legacy_automatic();
            candidate.reconcile_roles(subjects);
            *candidate = revised(candidate.clone(), current)?;
            if candidate != current {
                changed.push(candidate.id);
            }
        }
        self.groups = candidates;
        Ok(changed)
    }
}
