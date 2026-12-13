//! 调度准入与等待展示共用同一份实时判定。
use crate::coordinator::Engine;
use crate::*;
use std::collections::BTreeMap;

impl Engine {
    pub(super) fn scheduling_wait(
        &self,
        agent: &Agent,
        task: Id,
    ) -> Option<SchedulingWait> {
        if self.snapshot.workspace_failures.contains_key(&agent.id) {
            return Some(SchedulingWait::WorkspaceUnavailable);
        }
        if !agent.enabled {
            return Some(SchedulingWait::Disabled);
        }
        if let Some(execution) = agent.current {
            return Some(SchedulingWait::Busy { execution });
        }
        if self.snapshot.tasks.contains_key(&task)
            && !self.snapshot.task_ready(task)
        {
            return Some(SchedulingWait::Dependencies);
        }
        if self.controls.len() >= self.config.max_agents {
            return Some(SchedulingWait::GlobalCapacity);
        }
        let active = self.snapshot.agents.values().filter(|other| {
            other.current.is_some()
                && other.model == agent.model
                && other.backend == agent.backend
        });
        if self
            .config
            .max_per_model
            .is_some_and(|limit| active.count() >= limit)
        {
            return Some(SchedulingWait::ModelCapacity);
        }
        self.workspace_blocker(agent)
            .map(|agent| SchedulingWait::Workspace { agent })
    }

    /// 写角色在整个 Run 期间独占规范根，保持原有父子路径准入规则。
    fn workspace_blocker(&self, agent: &Agent) -> Option<Id> {
        let writes = |role: &str| {
            self.snapshot.roles.get(role).is_none_or(|role| role.write)
        };
        self.snapshot.agents.values().find_map(|other| {
            (other.current.is_some()
                && (writes(&agent.role) || writes(&other.role))
                && (agent.workspace.starts_with(&other.workspace)
                    || other.workspace.starts_with(&agent.workspace)))
            .then_some(other.id)
        })
    }

    pub(super) fn refresh_scheduling(&mut self) {
        let waiting = self
            .snapshot
            .agents
            .values()
            .flat_map(|agent| {
                agent.queue.iter().filter_map(|task| {
                    let execution = self.snapshot.execution(*task)?;
                    if execution.state.terminal() {
                        return None;
                    }
                    self.scheduling_wait(agent, *task)
                        .map(|reason| (*task, reason))
                })
            })
            .collect::<BTreeMap<_, _>>();
        if self.snapshot.scheduling != waiting {
            self.snapshot.scheduling = waiting;
            self.publish(EventKind::Changed);
        }
    }
}
