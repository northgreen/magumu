use crate::coordinator::Engine;
use crate::*;
use magumu_collaboration::{
    DecisionError, DeliveryCandidate, DeliveryEffect, RecipientInput,
};

pub(crate) fn decision_error(error: DecisionError) -> Error {
    match error {
        DecisionError::Collaboration(error) => Error::Collaboration(error),
        DecisionError::InvalidArguments(message) => {
            Error::InvalidArguments(message)
        }
        DecisionError::InvalidTransition(message) => {
            Error::InvalidTransition(message)
        }
        DecisionError::PermissionDenied(message) => {
            Error::PermissionDenied(message)
        }
    }
}
impl Engine {
    pub(crate) fn collaboration_recipient(
        &self,
        agent: Id,
        input: Id,
    ) -> Result<RecipientInput> {
        let owner = self.agent_of(agent)?;
        self.session_of(owner.session)?;
        Ok(RecipientInput {
            agent,
            input,
            session: owner.session,
            enabled: owner.enabled,
            active: self.active_input_run(agent).is_some(),
            pending: self
                .snapshot
                .interjections
                .iter()
                .filter(|item| {
                    item.agent == agent && !item.delivered && !item.withdrawn
                })
                .count(),
        })
    }
    pub(crate) fn collaboration_commit(
        &mut self,
        candidate: DeliveryCandidate,
        next_id: Id,
    ) -> Result<()> {
        if !candidate.is_current(&self.snapshot.collaboration) {
            return Err(Error::InvalidTransition("群候选来源已变化".into()));
        }
        for effect in &candidate.effects {
            if let DeliveryEffect::Send {
                delivery,
                text,
                blocks,
            } = effect
            {
                let current = self
                    .collaboration_recipient(delivery.agent, delivery.input)?;
                if current.session != delivery.session || !current.enabled {
                    return Err(Error::InvalidTransition(
                        "群投递会话已失效".into(),
                    ));
                }
                magumu_collaboration::check_recipients(&[current])
                    .map_err(decision_error)?;
                if text.trim().is_empty() || text.len() > 2_097_152 {
                    return Err(Error::InvalidArguments(
                        "群投递正文无效".into(),
                    ));
                }
                crate::attachments::validate_blocks(blocks)?;
            }
        }
        let effects = candidate
            .apply_to(&mut self.snapshot.collaboration)
            .map_err(decision_error)?;
        self.snapshot.next_id = next_id;
        for effect in effects {
            match effect {
                DeliveryEffect::Send {
                    delivery,
                    text,
                    blocks,
                } => {
                    self.send_message_with_id(
                        delivery.agent,
                        text,
                        blocks,
                        delivery.input,
                    )?;
                }
                DeliveryEffect::Withdraw { agent, input } => {
                    self.collaboration_withdraw(agent, input);
                }
                DeliveryEffect::ReconcileRuns { group } => {
                    self.collaboration_reconcile_runs(group);
                }
            }
        }
        Ok(())
    }
    fn collaboration_withdraw(&mut self, agent: Id, input: Id) {
        if let Some(turn) = self.snapshot.turns.get_mut(&input)
            && turn.execution.attempts.is_empty()
        {
            turn.execution.state = TaskState::Cancelled;
            turn.execution.revision += 1;
        }
        if let Some(owner) = self.snapshot.agents.get_mut(&agent) {
            owner.queue.retain(|queued| *queued != input);
        }
        for item in &mut self.snapshot.interjections {
            if item.id == input && !item.delivered {
                item.withdrawn = true;
            }
        }
    }
    fn collaboration_reconcile_runs(&mut self, group: Id) {
        let members = self
            .snapshot
            .collaboration
            .group(group)
            .map(|group| {
                group
                    .members
                    .iter()
                    .filter(|member| member.effective())
                    .map(|member| member.agent)
                    .collect::<std::collections::BTreeSet<_>>()
            })
            .unwrap_or_default();
        let runs = self
            .snapshot
            .runs
            .values()
            .filter(|run| {
                !members.contains(&run.agent)
                    && self.collaboration_cause(group, run.id).is_some()
            })
            .map(|run| run.id)
            .collect::<Vec<_>>();
        for run in runs {
            if let Some(control) = self.controls.get(&run) {
                control.cancel.cancel();
            }
        }
        let tasks = self
            .snapshot
            .collaboration
            .tasks
            .iter()
            .filter(|link| link.group == group)
            .filter_map(|link| self.snapshot.tasks.get(&link.task))
            .filter(|task| {
                task.assigned.is_some_and(|id| !members.contains(&id))
            })
            .map(|task| task.id)
            .collect::<Vec<_>>();
        for task in tasks {
            if let Err(error) = self.cancel_pending_tree(task, true) {
                self.snapshot
                    .notices
                    .push(format!("群撤员后任务{task}保持原终态：{error}",));
            }
        }
    }
}
