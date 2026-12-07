use crate::*;
use magumu_session_api::collaboration::{Failure as GroupFailure, TaskLink};
use std::{collections::BTreeMap, path::PathBuf};

/// Model capability facts frozen by the host, with no runtime resources.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewCapability {
    /// Effective model identity.
    pub model: String,
    /// Backend or model lacks a usable completion tool channel.
    pub unsupported: bool,
}

/// Frozen completion capabilities indexed by actual agent identity.
pub type ReviewCapabilities = BTreeMap<Id, ReviewCapability>;

/// Reviewer selection; only the host allocates new agent identities.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewerSelection {
    /// Explicit independent group member.
    Existing(Id),
    /// Create a managed independent reviewer with these exact inputs.
    Create {
        /// Agent name.
        name: String,
        /// Required role.
        role: String,
        /// Inherited model.
        model: String,
        /// Inherited workspace.
        workspace: PathBuf,
    },
}

/// Typed task creation data; contains no execution controls.
#[derive(Clone, Debug)]
pub struct ReviewTaskDraft {
    /// Full prompt including original obligations and child evidence.
    pub title: String,
    /// Review acceptance requirement.
    pub acceptance: String,
    /// Original task.
    pub parent: Id,
    /// Initial explicit budget.
    pub budget: TaskBudget,
}

/// Task relation publication to perform after successful binding.
#[derive(Clone, Debug)]
pub struct ReviewPublication {
    /// Actual reviewer to assign.
    pub reviewer: Id,
    /// Derived group relation, if the original task belongs to a group.
    pub link: Option<TaskLink>,
}

/// Independent review plan with a task-local source read set.
#[derive(Clone, Debug)]
pub struct ReviewPlan {
    /// Selection to realize using host-managed creation.
    pub reviewer: ReviewerSelection,
    /// Task creation inputs, prepared entirely by this domain.
    pub draft: ReviewTaskDraft,
    sequence: u64,
    tasks: Vec<(Id, u64, u64)>,
    agents: Vec<(Id, u64)>,
    link: Option<TaskLink>,
    group_revision: Option<u64>,
    role: Option<Role>,
    capability_agent: Id,
    capability: ReviewCapability,
}

/// Select an independent reviewer using visible membership and frozen model
/// facts. Task, role and agent data are read from the public data contract.
pub fn plan_review(
    snapshot: &Snapshot,
    task: Id,
    capabilities: &ReviewCapabilities,
) -> Result<ReviewPlan> {
    let target = snapshot.tasks.get(&task).ok_or(Failure::Cancelled)?;
    let executor = target.assigned.ok_or(Failure::Cancelled)?;
    let owner = snapshot.agents.get(&executor).ok_or(Failure::Cancelled)?;
    if target.completion.is_none() {
        return Err(invalid("缺少受管完成事实"));
    }
    let link = snapshot
        .collaboration
        .tasks
        .iter()
        .find(|link| link.task == task)
        .cloned();
    let (reviewer, capability_agent, group_revision, role) =
        select_reviewer(snapshot, task, executor, owner, link.as_ref())?;
    let capability = capabilities
        .get(&capability_agent)
        .ok_or(Failure::Cancelled)?
        .clone();
    task_model_ready(&capability.model, capability.unsupported)?;
    let mut agents = vec![(executor, owner.revision)];
    if capability_agent != executor {
        agents.push((
            capability_agent,
            snapshot.agents[&capability_agent].revision,
        ));
    }
    Ok(ReviewPlan {
        reviewer,
        draft: ReviewTaskDraft {
            title: review_prompt(snapshot, task)?,
            acceptance: "结构化审查原任务整体成果".into(),
            parent: task,
            budget: TaskBudget::default(),
        },
        sequence: snapshot.sequence,
        tasks: snapshot
            .tasks
            .iter()
            .map(|(id, task)| (*id, task.revision, task.lease))
            .collect(),
        agents,
        link,
        group_revision,
        role,
        capability_agent,
        capability,
    })
}

type Selection = (ReviewerSelection, Id, Option<u64>, Option<Role>);

fn select_reviewer(
    s: &Snapshot,
    task: Id,
    executor: Id,
    owner: &Agent,
    link: Option<&TaskLink>,
) -> Result<Selection> {
    if let Some(link) = link {
        let reviewer = link
            .reviewer
            .ok_or_else(|| invalid("群Task自动审查需要明确的独立审查成员"))?;
        if !s.agents.contains_key(&reviewer) {
            return Err(Failure::Cancelled);
        }
        let group = s
            .collaboration
            .groups
            .iter()
            .find(|group| group.id == link.group)
            .ok_or(Failure::Collaboration(GroupFailure::UnknownGroup {
                group: link.group,
            }))?;
        if !group
            .members
            .iter()
            .any(|m| m.agent == reviewer && m.effective())
        {
            return Err(Failure::Collaboration(GroupFailure::UnknownMember {
                agent: reviewer,
            }));
        }
        if reviewer == executor {
            return Err(Failure::InvalidArguments("执行者无法审查自己".into()));
        }
        return Ok((
            ReviewerSelection::Existing(reviewer),
            reviewer,
            Some(group.revision),
            None,
        ));
    }
    let role = s
        .roles
        .get("reviewer")
        .ok_or_else(|| Failure::Unknown("reviewer role".into()))?;
    Ok((
        ReviewerSelection::Create {
            name: format!("Task {task} reviewer"),
            role: "reviewer".into(),
            model: owner.model.clone(),
            workspace: owner.workspace.clone(),
        },
        executor,
        None,
        Some(role.clone()),
    ))
}

impl ReviewPlan {
    /// Check before allocating identities. Session changes with the same
    /// sequence are accepted; task/agent/group source revisions must match.
    pub fn check_source(
        &self,
        s: &Snapshot,
        capabilities: &ReviewCapabilities,
    ) -> Result<()> {
        if s.sequence != self.sequence {
            return Err(invalid("审查计划来源序列已失效"));
        }
        self.check_data(s, capabilities)
    }

    fn check_data(
        &self,
        s: &Snapshot,
        capabilities: &ReviewCapabilities,
    ) -> Result<()> {
        for (id, revision, lease) in &self.tasks {
            if s.tasks.get(id).is_none_or(|task| {
                task.revision != *revision || task.lease != *lease
            }) {
                return Err(invalid("审查计划任务来源已失效"));
            }
        }
        for (id, revision) in &self.agents {
            if s.agents.get(id).is_none_or(|a| a.revision != *revision) {
                return Err(invalid("审查计划主体来源已失效"));
            }
        }
        let link = s
            .collaboration
            .tasks
            .iter()
            .find(|link| link.task == self.draft.parent);
        let group_revision = link.and_then(|link| {
            s.collaboration
                .groups
                .iter()
                .find(|g| g.id == link.group)
                .map(|g| g.revision)
        });
        if link != self.link.as_ref()
            || group_revision != self.group_revision
            || (self.role.is_some()
                && s.roles.get("reviewer") != self.role.as_ref())
            || capabilities.get(&self.capability_agent)
                != Some(&self.capability)
        {
            return Err(invalid("审查计划成员、角色或模型来源已失效"));
        }
        Ok(())
    }

    /// Bind allocated identities after the host realizes this plan. Source
    /// data is rechecked while allowing sequence changes from host creation.
    pub fn bind(
        &self,
        s: &Snapshot,
        review: Id,
        reviewer: Id,
        capabilities: &ReviewCapabilities,
    ) -> Result<TaskDecision<ReviewPublication>> {
        self.check_data(s, capabilities)?;
        match &self.reviewer {
            ReviewerSelection::Existing(id) if *id != reviewer => {
                return Err(invalid("审查者与计划身份不一致"));
            }
            ReviewerSelection::Create {
                model,
                workspace,
                role,
                ..
            } => {
                let agent =
                    s.agents.get(&reviewer).ok_or(Failure::Cancelled)?;
                if agent.model != *model
                    || agent.workspace != *workspace
                    || agent.role != *role
                    || agent.backend.is_some()
                {
                    return Err(invalid("审查者与计划配置不一致"));
                }
            }
            _ => {}
        }
        let mut decision = bind_review(s, self.draft.parent, review, reviewer)?;
        decision.guard_graph(s);
        let mut agents = self.agents.clone();
        let actual = s.agents.get(&reviewer).ok_or(Failure::Cancelled)?;
        agents.push((reviewer, actual.revision));
        decision.review_source = Some(ReviewRead {
            task: self.draft.parent,
            agents,
            link: self.link.clone(),
            group_revision: self.group_revision,
            role: self.role.clone(),
        });
        let link = self.link.as_ref().map(|link| TaskLink {
            group: link.group,
            task: review,
            source: link.source,
            author: magumu_session_api::collaboration::Principal::User,
            reviewer: None,
        });
        Ok(decision.map(ReviewPublication { reviewer, link }))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ReviewRead {
    task: Id,
    agents: Vec<(Id, u64)>,
    link: Option<TaskLink>,
    group_revision: Option<u64>,
    role: Option<Role>,
}

impl ReviewRead {
    pub(crate) fn check(&self, s: &Snapshot) -> Result<()> {
        for (id, revision) in &self.agents {
            if s.agents.get(id).is_none_or(|a| a.revision != *revision) {
                return Err(invalid("审查候选主体来源已失效"));
            }
        }
        let link = s
            .collaboration
            .tasks
            .iter()
            .find(|link| link.task == self.task);
        let revision = link.and_then(|link| {
            s.collaboration
                .groups
                .iter()
                .find(|g| g.id == link.group)
                .map(|g| g.revision)
        });
        if link != self.link.as_ref()
            || revision != self.group_revision
            || (self.role.is_some()
                && s.roles.get("reviewer") != self.role.as_ref())
        {
            return Err(invalid("审查候选成员或角色来源已失效"));
        }
        Ok(())
    }
}

/// Preserve the existing blocked classification after a planning failure.
pub fn block_task_review(
    s: &Snapshot,
    task: Id,
    failure: Failure,
) -> Result<TaskDecision<()>> {
    if !s.tasks.contains_key(&task) {
        return Err(Failure::Cancelled);
    }
    let error = magumu_session_api::Error::from(failure);
    let mut decision = TaskDecision::changed(s, ());
    decision.metadata_mut(s, task).review_blocked =
        Some(format!("审查受阻：{}", error.kind()));
    Ok(decision)
}
