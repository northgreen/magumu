//! 群管理资格、成员来源与比较交换修订。
use crate::*;
use std::collections::BTreeSet;

/// 会话合同中群状态的同步领域操作。
pub trait CollaborationStateExt {
    /// 根据身份读取当前组。
    fn group(&self, id: Id) -> Result<&Group, Failure>;
    /// 可信用户与当前有效成员可读取组。
    fn require_member(
        &self,
        group: Id,
        principal: &Principal,
    ) -> Result<&Group, Failure>;
    /// 可信用户与当前有效管理员可管理组。
    fn require_manager(
        &self,
        group: Id,
        principal: &Principal,
    ) -> Result<&Group, Failure>;
    /// 创建组；全局主体存在性由宿主确认。
    #[allow(clippy::too_many_arguments)]
    fn create(
        &mut self,
        id: Id,
        name: String,
        coordinator: Id,
        members: Vec<Id>,
        budget: Budget,
        principal: &Principal,
    ) -> Result<(), Failure>;
    /// 比较修订后修改群名，沿创建群的名称约束。
    fn rename(
        &mut self,
        group: Id,
        revision: u64,
        name: String,
        principal: &Principal,
    ) -> Result<(), Failure>;
    /// 比较修订后添加或替换完整成员。
    fn update_member(
        &mut self,
        group: Id,
        revision: u64,
        member: Member,
        principal: &Principal,
    ) -> Result<(), Failure>;
    /// 移除成员并清理具名集合。
    fn remove_member(
        &mut self,
        group: Id,
        revision: u64,
        agent: Id,
        principal: &Principal,
    ) -> Result<(), Failure>;
    /// 设置由有效成员组成的具名集合。
    fn set_member_group(
        &mut self,
        group: Id,
        revision: u64,
        name: String,
        agents: Vec<Id>,
        principal: &Principal,
    ) -> Result<(), Failure>;
    /// 比较修订后修改暂停状态。
    fn pause(
        &mut self,
        group: Id,
        revision: u64,
        paused: bool,
        principal: &Principal,
    ) -> Result<(), Failure>;
}

fn next_revision(
    state: &State,
    group: Id,
    revision: u64,
    principal: &Principal,
) -> Result<u64, Failure> {
    let current = state.require_manager(group, principal)?;
    if current.revision != revision {
        return Err(Failure::Conflict {
            expected: revision,
            actual: current.revision,
        });
    }
    revision
        .checked_add(1)
        .ok_or_else(|| invalid("群组修订已耗尽"))
}

impl CollaborationStateExt for State {
    fn group(&self, id: Id) -> Result<&Group, Failure> {
        self.groups
            .iter()
            .find(|group| group.id == id)
            .ok_or(Failure::UnknownGroup { group: id })
    }

    fn require_member(
        &self,
        group: Id,
        principal: &Principal,
    ) -> Result<&Group, Failure> {
        let current = self.group(group)?;
        if let Principal::Agent { agent, .. } = principal
            && effective_member(current, *agent).is_err()
        {
            return Err(Failure::PermissionDenied { group });
        }
        Ok(current)
    }

    fn require_manager(
        &self,
        group: Id,
        principal: &Principal,
    ) -> Result<&Group, Failure> {
        let current = self.require_member(group, principal)?;
        if let Principal::Agent { agent, .. } = principal
            && !effective_member(current, *agent)?.manager
        {
            return Err(Failure::PermissionDenied { group });
        }
        Ok(current)
    }

    fn create(
        &mut self,
        id: Id,
        name: String,
        coordinator: Id,
        members: Vec<Id>,
        budget: Budget,
        principal: &Principal,
    ) -> Result<(), Failure> {
        validate_name(&name)?;
        validate_budget(&budget)?;
        if self.groups.iter().any(|group| group.id == id) {
            return Err(invalid("群组身份重复"));
        }
        if let Principal::Agent { agent, .. } = principal
            && *agent != coordinator
        {
            return Err(Failure::PermissionDenied { group: id });
        }
        let members = members
            .into_iter()
            .chain([coordinator])
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|agent| Member {
                agent,
                manager: agent == coordinator,
                explicit: true,
                automatic: false,
                interests: Vec::new(),
            })
            .collect();
        self.groups.push(Group {
            id,
            name,
            revision: 0,
            coordinator,
            members,
            member_groups: Vec::new(),
            automatic_rules: Vec::new(),
            automatic_sources: Vec::new(),
            automatic_exclusions: Vec::new(),
            paused: false,
            budget,
        });
        Ok(())
    }

    fn rename(
        &mut self,
        group: Id,
        revision: u64,
        name: String,
        principal: &Principal,
    ) -> Result<(), Failure> {
        let next = next_revision(self, group, revision, principal)?;
        validate_name(&name)?;
        let current = group_mut(self, group);
        current.name = name;
        current.revision = next;
        Ok(())
    }

    fn update_member(
        &mut self,
        group: Id,
        revision: u64,
        mut member: Member,
        principal: &Principal,
    ) -> Result<(), Failure> {
        let next = next_revision(self, group, revision, principal)?;
        let current = self.group(group)?;
        let mut candidate = current.clone();
        candidate.validate_automatic()?;
        candidate.preserve_legacy_automatic();
        if effective(&member) {
            candidate
                .automatic_exclusions
                .retain(|id| *id != member.agent);
        }
        candidate.automatic_sources.retain(|source| {
            !matches!(source, AutomaticSource::Managed { agent }
                if *agent == member.agent)
        });
        if member.automatic {
            candidate.automatic_sources.push(AutomaticSource::Managed {
                agent: member.agent,
            });
        }
        member.automatic = candidate
            .automatic_sources
            .iter()
            .any(|source| source_agent(source) == member.agent);
        if member.agent == current.coordinator
            && (!member.manager || !effective(&member))
        {
            return Err(invalid("协调者须保持有效成员及管理资格"));
        }
        match candidate
            .members
            .iter_mut()
            .find(|item| item.agent == member.agent)
        {
            Some(item) => *item = member,
            None => candidate.members.push(member),
        }
        candidate.refresh_automatic_members();
        candidate.validate_automatic()?;
        candidate.revision = next;
        *group_mut(self, group) = candidate;
        Ok(())
    }

    fn remove_member(
        &mut self,
        group: Id,
        revision: u64,
        agent: Id,
        principal: &Principal,
    ) -> Result<(), Failure> {
        let next = next_revision(self, group, revision, principal)?;
        let current = self.group(group)?;
        if agent == current.coordinator {
            return Err(invalid("协调者须保留在组内"));
        }
        if !current.members.iter().any(|member| member.agent == agent) {
            return Err(Failure::UnknownMember { agent });
        }
        let current = group_mut(self, group);
        current.preserve_legacy_automatic();
        current.members.retain(|member| member.agent != agent);
        current
            .automatic_sources
            .retain(|s| source_agent(s) != agent);
        if !current.automatic_exclusions.contains(&agent) {
            current.automatic_exclusions.push(agent);
        }
        for subgroup in &mut current.member_groups {
            subgroup.agents.retain(|item| *item != agent);
        }
        current.revision = next;
        Ok(())
    }

    fn set_member_group(
        &mut self,
        group: Id,
        revision: u64,
        name: String,
        agents: Vec<Id>,
        principal: &Principal,
    ) -> Result<(), Failure> {
        let next = next_revision(self, group, revision, principal)?;
        validate_name(&name)?;
        let current = self.group(group)?;
        let agents: BTreeSet<_> = agents.into_iter().collect();
        for agent in &agents {
            effective_member(current, *agent)?;
        }
        let value = MemberGroup {
            name,
            agents: agents.into_iter().collect(),
        };
        let current = group_mut(self, group);
        match current
            .member_groups
            .iter_mut()
            .find(|item| item.name == value.name)
        {
            Some(item) => *item = value,
            None => current.member_groups.push(value),
        }
        current.revision = next;
        Ok(())
    }

    fn pause(
        &mut self,
        group: Id,
        revision: u64,
        paused: bool,
        principal: &Principal,
    ) -> Result<(), Failure> {
        let next = next_revision(self, group, revision, principal)?;
        let current = group_mut(self, group);
        current.paused = paused;
        current.revision = next;
        Ok(())
    }
}
