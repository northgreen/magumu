//! 独立的群状态与一次性提交操作。
use super::types::*;
use crate::{ContentBlock, Id};
use composition_compat::{ComponentValue, PortableValue};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// 由宿主单写者持有的群协作状态。
#[derive(
    Clone,
    Debug,
    Default,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.collaboration.state", version = 1)]
#[serde(deny_unknown_fields)]
pub struct State {
    /// 已接受的协调者路由，原消息和投递身份保持唯一。
    #[serde(default)]
    pub routes: Vec<RoutingDecision>,
    /// 群任务关联，Task状态保持由外围唯一目录拥有。
    #[serde(default)]
    pub tasks: Vec<TaskLink>,
    /// 按创建顺序保存的群组。
    #[serde(default)]
    pub groups: Vec<Group>,
    /// 按接受顺序保存的消息。
    #[serde(default)]
    pub messages: Vec<GroupMessage>,
    /// 由宿主维护的历史来源关联。
    #[serde(default)]
    pub origins: Vec<Origin>,
}

pub(super) fn invalid(message: &str) -> Failure {
    Failure::Invalid {
        message: message.into(),
    }
}

pub(super) fn validate_name(name: &str) -> Result<(), Failure> {
    if !(1..=128).contains(&name.chars().count())
        || name.chars().any(char::is_control)
    {
        return Err(invalid("名称须为 1..128 个字符且无控制字符"));
    }
    Ok(())
}

fn effective_member(group: &Group, agent: Id) -> Result<&Member, Failure> {
    group
        .members
        .iter()
        .find(|member| {
            member.agent == agent
                && member.effective()
                && !group.automatic_exclusions.contains(&agent)
        })
        .ok_or(Failure::UnknownMember { agent })
}

impl State {
    /// 根据身份读取当前组。
    pub fn group(&self, id: Id) -> Result<&Group, Failure> {
        self.groups
            .iter()
            .find(|group| group.id == id)
            .ok_or(Failure::UnknownGroup { group: id })
    }

    /// 允许可信用户与当前有效成员读取组。
    pub fn require_member(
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

    /// 允许可信用户与当前有效管理员管理组。
    pub fn require_manager(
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

    fn management_revision(
        &self,
        group: Id,
        revision: u64,
        principal: &Principal,
    ) -> Result<u64, Failure> {
        let current = self.require_manager(group, principal)?;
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

    pub(super) fn group_mut(&mut self, id: Id) -> &mut Group {
        self.groups
            .iter_mut()
            .find(|group| group.id == id)
            .expect("完整预检已确认群组存在")
    }

    /// 创建组；全局 Agent 存在性与角色由宿主确认。
    #[allow(clippy::too_many_arguments)]
    pub fn create(
        &mut self,
        id: Id,
        name: String,
        coordinator: Id,
        members: Vec<Id>,
        budget: Budget,
        principal: &Principal,
    ) -> Result<(), Failure> {
        validate_name(&name)?;
        budget.validate()?;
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

    /// 比较修订后添加或替换完整成员值。
    pub fn update_member(
        &mut self,
        group: Id,
        revision: u64,
        mut member: Member,
        principal: &Principal,
    ) -> Result<(), Failure> {
        let next = self.management_revision(group, revision, principal)?;
        let current = self.group(group)?;
        let mut candidate = current.clone();
        candidate.validate_automatic()?;
        candidate.preserve_legacy_automatic();
        if member.explicit || member.automatic {
            candidate
                .automatic_exclusions
                .retain(|id| *id != member.agent);
        }
        candidate.automatic_sources.retain(|source| {
            !matches!(source, AutomaticSource::Managed { agent } if *agent == member.agent)
        });
        if member.automatic {
            candidate.automatic_sources.push(AutomaticSource::Managed {
                agent: member.agent,
            });
        }
        member.automatic = candidate
            .automatic_sources
            .iter()
            .any(|source| source.agent() == member.agent);
        if member.agent == current.coordinator
            && (!member.manager || !member.effective())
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
        *self.group_mut(group) = candidate;
        Ok(())
    }

    /// 比较修订后移除成员并清除具名集合中的引用。
    pub fn remove_member(
        &mut self,
        group: Id,
        revision: u64,
        agent: Id,
        principal: &Principal,
    ) -> Result<(), Failure> {
        let next = self.management_revision(group, revision, principal)?;
        let current = self.group(group)?;
        if agent == current.coordinator {
            return Err(invalid("协调者须保留在组内"));
        }
        if !current.members.iter().any(|member| member.agent == agent) {
            return Err(Failure::UnknownMember { agent });
        }
        let current = self.group_mut(group);
        current.preserve_legacy_automatic();
        current.members.retain(|member| member.agent != agent);
        current
            .automatic_sources
            .retain(|source| source.agent() != agent);
        if !current.automatic_exclusions.contains(&agent) {
            current.automatic_exclusions.push(agent);
        }
        for subgroup in &mut current.member_groups {
            subgroup.agents.retain(|item| *item != agent);
        }
        current.revision = next;
        Ok(())
    }

    /// 比较修订后设置具名集合，所有身份须为当前有效成员。
    pub fn set_member_group(
        &mut self,
        group: Id,
        revision: u64,
        name: String,
        agents: Vec<Id>,
        principal: &Principal,
    ) -> Result<(), Failure> {
        let next = self.management_revision(group, revision, principal)?;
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
        let current = self.group_mut(group);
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

    /// 比较修订后修改传播暂停状态。
    pub fn pause(
        &mut self,
        group: Id,
        revision: u64,
        paused: bool,
        principal: &Principal,
    ) -> Result<(), Failure> {
        let next = self.management_revision(group, revision, principal)?;
        let current = self.group_mut(group);
        current.paused = paused;
        current.revision = next;
        Ok(())
    }

    /// 实时计算接收者；显式提及优先，结果按身份排序去重。
    pub fn recipients(
        &self,
        group: Id,
        principal: &Principal,
        text: &str,
        mentions: &[Mention],
    ) -> Result<Vec<Id>, Failure> {
        let current = self.require_member(group, principal)?;
        current.budget.validate()?;
        if current.paused {
            return Err(Failure::Paused { group });
        }
        let mut agents = BTreeSet::new();
        for mention in mentions {
            match mention {
                Mention::Agent { agent } => {
                    effective_member(current, *agent)?;
                    agents.insert(*agent);
                }
                Mention::MemberGroup { name } => {
                    let subgroup = current
                        .member_groups
                        .iter()
                        .find(|item| item.name == *name)
                        .ok_or_else(|| Failure::UnknownMemberGroup {
                            name: name.clone(),
                        })?;
                    for agent in &subgroup.agents {
                        effective_member(current, *agent)?;
                        agents.insert(*agent);
                    }
                }
            }
        }
        if mentions.is_empty() {
            match principal {
                Principal::User => {
                    effective_member(current, current.coordinator)?;
                    agents.insert(current.coordinator);
                }
                Principal::Agent { .. } => {
                    for member in &current.members {
                        if current.matches_interests(member, text) {
                            agents.insert(member.agent);
                        }
                    }
                }
            }
        }
        if let Principal::Agent { agent, .. } = principal {
            agents.remove(agent);
        }
        Ok(agents.into_iter().collect())
    }

    pub(super) fn message(
        &self,
        group: Id,
        id: Id,
    ) -> Result<&GroupMessage, Failure> {
        self.messages
            .iter()
            .find(|message| message.id == id && message.group == group)
            .ok_or(Failure::UnknownMessage { message: id })
    }

    /// 按原接受顺序分页，读取时实时核对成员资格。
    pub fn messages(
        &self,
        group: Id,
        principal: &Principal,
        after: Option<Id>,
        limit: usize,
    ) -> Result<Vec<GroupMessage>, Failure> {
        self.require_member(group, principal)?;
        if !(1..=200).contains(&limit) {
            return Err(invalid("读取数量须为 1..200"));
        }
        let start = match after {
            Some(id) => {
                self.message(group, id)?;
                self.messages
                    .iter()
                    .position(|item| item.id == id)
                    .expect("消息预检已确认游标存在")
                    + 1
            }
            None => 0,
        };
        Ok(self.messages[start..]
            .iter()
            .filter(|message| message.group == group)
            .take(limit)
            .cloned()
            .collect())
    }

    /// 预检正文、回复与接收者；附件内容由宿主验证。
    pub fn validate_post(
        &self,
        group: Id,
        principal: &Principal,
        text: &str,
        blocks: &[ContentBlock],
        mentions: &[Mention],
        reply_to: Option<Id>,
    ) -> Result<Vec<Id>, Failure> {
        let recipients = self.recipients(group, principal, text, mentions)?;
        if text.len() > 1024 * 1024 || (text.is_empty() && blocks.is_empty()) {
            return Err(invalid("正文须为 1..1MiB 字节或包含附件"));
        }
        if let Some(reply) = reply_to {
            self.message(group, reply)?;
        }
        Ok(recipients)
    }

    /// 宿主完成预检及稳定输入身份分配后，原子提交消息。
    pub fn insert_post(
        &mut self,
        message: GroupMessage,
    ) -> Result<(), Failure> {
        let current = self.group(message.group)?;
        current.budget.validate()?;
        if self.messages.iter().any(|item| item.id == message.id) {
            return Err(invalid("群消息身份重复"));
        }
        let targets: BTreeSet<_> = message
            .deliveries
            .iter()
            .map(|delivery| delivery.agent)
            .collect();
        if targets.len() != message.deliveries.len() {
            return Err(invalid("群消息接收者重复"));
        }
        if message.root != message.id {
            let root = self.message(message.group, message.root)?;
            if root.root != root.id {
                return Err(invalid("传播根须指向根消息"));
            }
        }
        if let Some(reply) = message.reply_to {
            self.message(message.group, reply)?;
        }
        let used = self
            .messages
            .iter()
            .filter(|item| item.root == message.root)
            .try_fold(message.deliveries.len(), |total, item| {
                total.checked_add(item.deliveries.len())
            });
        if message.hops > current.budget.max_hops
            || used.is_none_or(|used| used > current.budget.max_deliveries)
        {
            return Err(Failure::BudgetExceeded { root: message.root });
        }
        self.messages.push(message);
        Ok(())
    }
}
