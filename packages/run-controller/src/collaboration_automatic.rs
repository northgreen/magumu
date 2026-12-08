//! 角色自动成员在Actor提交点同步，运行与存储仍沿原生命周期。
use crate::collaboration::{AutomaticRule, Principal};
use crate::coordinator::Engine;
use crate::*;
use serde_json::{Value, json};

pub(crate) trait CollaborationAutomaticSnapshotExt {
    fn collaboration_role_subjects(&self) -> Vec<(Id, String)>;
}
impl CollaborationAutomaticSnapshotExt for Snapshot {
    /// 角色身份采集只读取当前主体，匹配规则由群领域拥有。
    fn collaboration_role_subjects(&self) -> Vec<(Id, String)> {
        self.agents
            .values()
            .map(|agent| (agent.id, agent.role.clone()))
            .collect()
    }
}

impl Engine {
    /// 角色来源与成员事实完成后才发布外层Agent或管理事务。
    pub(crate) fn sync_collaboration_automatic(&mut self) -> Result<()> {
        let subjects = self.snapshot.collaboration_role_subjects();
        let changed = self
            .snapshot
            .collaboration
            .sync_automatic_roles(&subjects)?;
        for group in changed {
            self.collaboration_members_changed_unpublished(group);
        }
        Ok(())
    }

    /// 规则使用当前角色目录和管理身份检查，候选一次进入群状态。
    pub(crate) fn set_collaboration_automatic_roles(
        &mut self,
        principal: Principal,
        group: Id,
        revision: u64,
        rules: Vec<AutomaticRule>,
    ) -> Result<Value> {
        self.snapshot
            .collaboration
            .require_manager(group, &principal)?;
        for rule in &rules {
            self.role_of(&rule.role)?;
        }
        let subjects = self.snapshot.collaboration_role_subjects();
        self.snapshot.collaboration.set_automatic_roles(
            group, revision, rules, &subjects, &principal,
        )?;
        self.collaboration_members_changed_unpublished(group);
        self.publish(EventKind::Changed);
        Ok(json!({"id": group,
            "group": self.snapshot.collaboration.group(group)?}))
    }

    /// 手动来源修改后重新计算角色来源；失败保持原群与外部运行原样。
    pub(crate) fn upsert_collaboration_member(
        &mut self,
        principal: Principal,
        group: Id,
        revision: u64,
        member: crate::collaboration::Member,
    ) -> Result<Value> {
        self.agent_of(member.agent)?;
        let previous = self.snapshot.collaboration.group(group)?.clone();
        self.snapshot
            .collaboration
            .update_member(group, revision, member, &principal)?;
        if let Err(error) = self.sync_collaboration_automatic() {
            *self
                .snapshot
                .collaboration
                .groups
                .iter_mut()
                .find(|item| item.id == group)
                .unwrap() = previous;
            return Err(error);
        }
        self.collaboration_members_changed_unpublished(group);
        self.publish(EventKind::Changed);
        Ok(json!({"id": group}))
    }
}
