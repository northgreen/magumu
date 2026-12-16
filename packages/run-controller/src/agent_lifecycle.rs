//! Agent 关闭由 Actor 分阶段推进，Done 与 Journal 回执继续正常消费。
use crate::coordinator::Engine;
use crate::*;
#[cfg(test)]
mod tests;

impl Engine {
    pub(crate) async fn restore_agent_compression(&mut self) -> Result<()> {
        let application = self.client.application();
        for agent in self.snapshot.agents.values() {
            let graph = crate::components::automatic_compression::AgentCompression::mount(
                &application,
                agent.id,
                agent.enabled && self.config.mounts_automatic_compression(&agent.name),
            ).await?;
            self.agent_compression.insert(agent.id, graph);
        }
        Ok(())
    }

    pub(crate) async fn close_agent_compression(&mut self) -> Result<()> {
        let mut result = Ok(());
        for (_, graph) in std::mem::take(&mut self.agent_compression) {
            result = result.and(graph.close().await);
        }
        result
    }

    pub(crate) fn compression_context(
        &self,
        agent: Id,
    ) -> Option<composition_compat::GuestContext> {
        self.agent_compression
            .get(&agent)
            .map(|graph| graph.context())
    }

    pub(crate) fn child_compression_context(
        &self,
        mut run: Id,
    ) -> Option<composition_compat::GuestContext> {
        while let Some(domain) = self.snapshot.subagents.get(&run) {
            if let Some(owner) = domain.owner_agent {
                return self.compression_context(owner);
            }
            run = domain.parent_run?;
        }
        self.compression_context(self.snapshot.runs.get(&run)?.agent)
    }

    pub(crate) fn lifecycle_command(
        command: &Command,
    ) -> Option<(Id, AgentLifecycleOperation)> {
        use AgentLifecycleOperation::*;
        match command {
            Command::SetAgentEnabled {
                agent,
                enabled: false,
            } => Some((*agent, Stop)),
            Command::RestartAgent { agent } => Some((*agent, Restart)),
            Command::DestroyAgent { agent } => Some((*agent, Destroy)),
            _ => None,
        }
    }

    pub(crate) fn ensure_agent_available(&self, agent: Id) -> Result<()> {
        if self.snapshot.retired_agents.contains_key(&agent) {
            return Err(Error::InvalidTransition(format!(
                "Agent {agent} 已销毁"
            )));
        }
        if self.snapshot.agent_lifecycle.contains_key(&agent) {
            return Err(Error::InvalidTransition(format!(
                "Agent {agent} 正在关闭"
            )));
        }
        if !self.snapshot.agents.contains_key(&agent) {
            return Err(Error::Unknown(format!("agent {agent}")));
        }
        Ok(())
    }

    pub(crate) fn check_lifecycle_mutation(
        &self,
        command: &Command,
    ) -> Result<()> {
        let agent = match command {
            Command::RetryAgentWorkspace { agent }
            | Command::SetAgentEnabled { agent, .. }
            | Command::ChangeModel { agent, .. }
            | Command::ClearSession { agent }
            | Command::SendMessage { agent, .. }
            | Command::Interject { agent, .. }
            | Command::StartBtw { agent, .. }
            | Command::UpdateInput { agent, .. }
            | Command::WithdrawInput { agent, .. }
            | Command::FlushContext { agent }
            | Command::RebuildContext { agent }
            | Command::SetSupervisor { agent, .. }
            | Command::AssignTask { agent, .. }
            | Command::Handoff { agent, .. }
            | Command::StartTask { agent, .. }
            | Command::Assign { agent, .. } => Some(*agent),
            Command::Send { from, to, .. } => {
                self.ensure_agent_available(*from)?;
                Some(*to)
            }
            _ => None,
        };
        if let Some(agent) = agent {
            self.ensure_agent_available(agent)?;
        }
        Ok(())
    }

    /// 返回 true 表示应把回复挂到该关闭操作，false 表示幂等完成。
    pub(crate) fn begin_agent_lifecycle(
        &mut self,
        agent: Id,
        operation: AgentLifecycleOperation,
    ) -> Result<bool> {
        if let Some(pending) = self.snapshot.agent_lifecycle.get_mut(&agent) {
            if pending.operation != operation {
                return Err(Error::InvalidTransition(format!(
                    "Agent {agent} 已有 {:?} 关闭操作",
                    pending.operation,
                )));
            }
            if pending.stage == AgentLifecycleStage::Execution {
                if let Some(error) = &pending.error {
                    return Err(error.clone());
                }
            } else {
                // 最终收尾会再次实际调用 release，执行失败保持原故障。
                pending.error = None;
            }
            return Ok(true);
        }
        if operation == AgentLifecycleOperation::Destroy
            && self.snapshot.retired_agents.contains_key(&agent)
        {
            return Ok(false);
        }
        self.ensure_agent_available(agent)?;
        if operation == AgentLifecycleOperation::Restart {
            self.ensure_workspace_available(agent)?;
        }
        self.snapshot.agent_lifecycle.insert(
            agent,
            AgentLifecycle {
                operation,
                stage: AgentLifecycleStage::Execution,
                error: None,
            },
        );
        self.quiesce_agent(agent)?;
        let cleanup_error = self
            .cleanup_failures
            .iter()
            .find(|(run, _)| {
                self.snapshot.runs.get(run).is_some_and(|run| {
                    self.lifecycle_owns_agent(agent, run.agent)
                })
            })
            .map(|(_, error)| error.clone());
        self.snapshot.agent_lifecycle.get_mut(&agent).unwrap().error =
            cleanup_error;
        self.publish(EventKind::Changed);
        Ok(true)
    }

    /// 先关闭准入，再撤销输入并取消真实执行；此处从不等待 Done。
    pub(crate) fn quiesce_agent(&mut self, agent: Id) -> Result<()> {
        let owner = self
            .snapshot
            .agents
            .get_mut(&agent)
            .ok_or_else(|| Error::Unknown(format!("agent {agent}")))?;
        owner.enabled = false;
        owner.revision += 1;
        owner.queue.clear();
        let session = owner.session;
        if let Some(job) = self.historians.get(&session) {
            job.cancel.cancel();
        }
        for item in &mut self.snapshot.interjections {
            if item.agent == agent && !item.delivered {
                item.withdrawn = true;
            }
        }
        let executions = self
            .snapshot
            .executions()
            .filter(|record| {
                record.assigned == Some(agent)
                    && !record.state.terminal()
                    && record.state != TaskState::AwaitingReview
            })
            .map(|record| record.id)
            .collect::<Vec<_>>();
        for id in executions {
            let unstarted = self
                .snapshot
                .tasks
                .get(&id)
                .is_some_and(|task| task.attempts.is_empty());
            if unstarted {
                let task = self.snapshot.tasks.get_mut(&id).unwrap();
                task.assigned = None;
                task.state = TaskState::Unassigned;
                task.revision += 1;
                task.lease += 1;
                self.snapshot.task_metadata.entry(id).or_default().started =
                    false;
                self.snapshot.scheduling.remove(&id);
            } else {
                self.cancel_pending_tree(id, true)?;
            }
        }
        let runs = self
            .snapshot
            .runs
            .values()
            .filter(|run| self.lifecycle_owns_agent(agent, run.agent))
            .map(|run| run.id)
            .collect::<Vec<_>>();
        for run in runs {
            self.btw_pending.remove(&run);
            if let Some(control) = self.controls.get_mut(&run) {
                control.pause = false;
                control.handoff = None;
                control.cancel.cancel();
            }
        }
        for domain in
            self.snapshot.subagents.values().filter(|domain| {
                self.lifecycle_owns_agent(agent, domain.agent.id)
            })
        {
            if let Some(job) = self.historians.get(&domain.agent.session) {
                job.cancel.cancel();
            }
        }
        Ok(())
    }

    pub(crate) fn lifecycle_owns_agent(&self, owner: Id, subject: Id) -> bool {
        if owner == subject {
            return true;
        }
        let Some(domain) = self
            .snapshot
            .subagents
            .values()
            .find(|domain| domain.agent.id == subject)
        else {
            return false;
        };
        if domain.owner_agent == Some(owner) {
            return true;
        }
        domain
            .parent_run
            .and_then(|run| self.snapshot.runs.get(&run))
            .is_some_and(|run| self.lifecycle_owns_agent(owner, run.agent))
    }

    fn agent_lifecycle_drained(&self, agent: Id) -> bool {
        let active = self.controls.keys().any(|id| {
            self.snapshot
                .runs
                .get(id)
                .is_some_and(|run| self.lifecycle_owns_agent(agent, run.agent))
        });
        let historian =
            self.snapshot.agents.get(&agent).is_some_and(|owner| {
                self.historians.contains_key(&owner.session)
            });
        let child_historian = self.snapshot.subagents.values().any(|domain| {
            self.lifecycle_owns_agent(agent, domain.agent.id)
                && self.historians.contains_key(&domain.agent.session)
        });
        !active && !historian && !child_historian
    }

    /// 仅在前一批持久提交完成后推进最终状态，确认绑定最终检查点。
    pub(crate) async fn settle_agent_lifecycles(&mut self) {
        if let Some(error) = self.storage_error.clone() {
            let waiters = std::mem::take(&mut self.lifecycle_waiters);
            for (_, replies) in waiters {
                for (kind, reply) in replies {
                    self.confirm_command(kind, reply, Err(error.clone()));
                }
            }
            return;
        }
        if !self.commits.is_empty() || !self.checkpoints.is_empty() {
            return;
        }
        let failed = self
            .snapshot
            .agent_lifecycle
            .iter()
            .filter_map(|(id, state)| {
                state
                    .error
                    .clone()
                    .filter(|_| self.agent_lifecycle_drained(*id))
                    .map(|error| (*id, error))
            })
            .collect::<Vec<_>>();
        for (agent, error) in failed {
            for (kind, reply) in
                self.lifecycle_waiters.remove(&agent).unwrap_or_default()
            {
                self.confirm_command(kind, reply, Err(error.clone()));
            }
        }
        let ready = self
            .snapshot
            .agent_lifecycle
            .iter()
            .filter(|(id, state)| {
                state.error.is_none() && self.agent_lifecycle_drained(**id)
            })
            .map(|(id, state)| (*id, state.operation))
            .collect::<Vec<_>>();
        for (agent, operation) in ready {
            self.snapshot.agent_lifecycle.get_mut(&agent).unwrap().stage =
                AgentLifecycleStage::Finalization;
            let result = self.finish_agent_lifecycle(agent, operation).await;
            if let Err(error) = &result {
                self.snapshot.agent_lifecycle.get_mut(&agent).unwrap().error =
                    Some(error.clone());
            } else {
                self.snapshot.agent_lifecycle.remove(&agent);
            }
            self.publish(EventKind::Changed);
            for (kind, reply) in
                self.lifecycle_waiters.remove(&agent).unwrap_or_default()
            {
                self.confirm_command(
                    kind,
                    reply,
                    result.clone().map(|()| agent),
                );
            }
        }
    }

    fn retire_released_btw(&mut self, branches: Vec<(Id, Id)>) {
        for (run, session) in branches {
            self.btw_closing.insert(run);
            self.finish_btw(run);
            // The release barrier has already accepted this branch's session.
            self.instruction_releases.remove(&session);
        }
    }

    async fn finish_agent_lifecycle(
        &mut self,
        agent: Id,
        operation: AgentLifecycleOperation,
    ) -> Result<()> {
        use AgentLifecycleOperation::*;
        let branches = self
            .snapshot
            .subagents
            .values()
            .filter(|domain| {
                domain.read_only
                    && (operation == Destroy || domain.parent_run.is_none())
                    && self.lifecycle_owns_agent(agent, domain.agent.id)
            })
            .map(|domain| (domain.run, domain.agent.session))
            .collect::<Vec<_>>();
        if operation != Destroy {
            self.instruction_releases
                .extend(branches.iter().map(|(_, session)| *session));
            self.drain_instruction_releases().await?;
            let remount = operation == Restart
                && self.snapshot.agents.get(&agent).is_some_and(|owner| {
                    self.config.mounts_automatic_compression(&owner.name)
                });
            if let Some(graph) = self.agent_compression.get_mut(&agent) {
                graph.set_enabled(false).await?;
                graph.set_enabled(remount).await?;
            }
            self.retire_released_btw(branches);
            let owner = self
                .snapshot
                .agents
                .get_mut(&agent)
                .ok_or_else(|| Error::Unknown(format!("agent {agent}")))?;
            owner.current = None;
            owner.enabled = operation == Restart;
            owner.revision += 1;
            return Ok(());
        }
        let session = self
            .snapshot
            .agents
            .get(&agent)
            .ok_or_else(|| Error::Unknown(format!("agent {agent}")))?
            .session;
        self.instruction_releases.insert(session);
        let child_sessions = self
            .snapshot
            .subagents
            .values()
            .filter(|domain| self.lifecycle_owns_agent(agent, domain.agent.id))
            .map(|domain| domain.agent.session)
            .collect::<Vec<_>>();
        self.instruction_releases.extend(child_sessions);
        self.drain_instruction_releases().await?;
        if let Some(graph) = self.agent_compression.get(&agent) {
            graph.close().await?;
            self.agent_compression.remove(&agent);
        }
        magumu_collaboration::retire_agent(
            &mut self.snapshot.collaboration,
            agent,
        )?;
        self.retire_released_btw(branches);
        let mut owner = self.snapshot.agents.remove(&agent).unwrap();
        owner.current = None;
        owner.queue.clear();
        self.snapshot.retired_agents.insert(agent, owner);
        self.client.release_execution_domain(agent);
        self.snapshot.created_agents.remove(&agent);
        self.snapshot.workspace_failures.remove(&agent);
        self.snapshot.workspace_recoveries.remove(&agent);
        self.snapshot.agent_thinking.remove(&agent);
        self.snapshot.model_selections.remove(&agent);
        self.snapshot.supervisors.retain(|id| *id != agent);
        self.snapshot.approval.agents.remove(&agent);
        self.snapshot.approval.revision += 1;
        let owned_runs = self
            .snapshot
            .runs
            .values()
            .filter(|run| self.lifecycle_owns_agent(agent, run.agent))
            .map(|run| run.id)
            .collect::<std::collections::BTreeSet<_>>();
        self.auto_grants
            .retain(|(run, _), _| !owned_runs.contains(run));
        for mail in &mut self.snapshot.mail {
            if mail.to == agent
                && matches!(
                    mail.delivery,
                    MailDelivery::Pending | MailDelivery::Queued { .. }
                )
            {
                mail.delivery = MailDelivery::RecipientDestroyed;
            }
        }
        Ok(())
    }
}
