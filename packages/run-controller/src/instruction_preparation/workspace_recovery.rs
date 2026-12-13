use crate::{Agent, Error, EventKind, Id, Result, coordinator::Engine};
use magumu_session_api::WorkspaceDiagnostic;
use std::collections::{BTreeMap, BTreeSet};
use tokio_util::sync::CancellationToken;

type WorkspaceResult = Option<WorkspaceDiagnostic>;

impl Engine {
    pub(super) async fn restore_workspace_instructions(
        &mut self,
        agents: BTreeMap<Id, Agent>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let mut prepared = BTreeMap::new();
        for (session, agent) in agents {
            let result = self
                .freeze_instructions(session, &agent.workspace, cancel)
                .await;
            let result = workspace_result(result)?;
            self.record_workspace_result(agent.id, result.clone());
            prepared.insert(session, result);
        }
        for (source, agent) in self.ordered_btw_sessions() {
            let source = source.ok_or_else(|| {
                Error::Configuration("恢复btw缺少来源会话".into())
            })?;
            let result = self
                .restore_btw_instructions(source, &agent, &mut prepared, cancel)
                .await?;
            self.record_workspace_result(agent.id, result.clone());
            prepared.insert(agent.session, result);
        }
        Ok(())
    }

    async fn restore_btw_instructions(
        &self,
        source: Id,
        agent: &Agent,
        prepared: &mut BTreeMap<Id, WorkspaceResult>,
        cancel: &CancellationToken,
    ) -> Result<WorkspaceResult> {
        if let std::collections::btree_map::Entry::Vacant(entry) =
            prepared.entry(source)
        {
            // 已归档的来源会话没有活动 Agent，使用旁路冻结的原路径。
            let result = self
                .freeze_instructions(source, &agent.workspace, cancel)
                .await;
            entry.insert(workspace_result(result)?);
        }
        if let Some(diagnostic) = &prepared[&source] {
            return Ok(Some(diagnostic.clone()));
        }
        workspace_result(
            self.inherit_instructions(agent.session, source, cancel)
                .await,
        )
    }

    fn ordered_btw_sessions(&self) -> Vec<(Option<Id>, Agent)> {
        let mut domains = self
            .snapshot
            .subagents
            .values()
            .filter(|domain| domain.read_only)
            .collect::<Vec<_>>();
        domains.sort_by_key(|domain| domain.depth);
        domains
            .into_iter()
            .map(|domain| (domain.owner_session, domain.agent.clone()))
            .collect()
    }

    fn record_workspace_result(&mut self, agent: Id, result: WorkspaceResult) {
        if let Some(diagnostic) = result {
            self.snapshot.workspace_recoveries.remove(&agent);
            self.snapshot.workspace_failures.insert(agent, diagnostic);
            return;
        }
        if let Some(diagnostic) =
            self.snapshot.workspace_failures.remove(&agent)
            && self.snapshot.agents.contains_key(&agent)
        {
            self.snapshot.workspace_recoveries.insert(agent, diagnostic);
        }
    }

    pub(crate) async fn retry_agent_workspace(
        &mut self,
        agent: Id,
    ) -> Result<Id> {
        self.ensure_agent_available(agent)?;
        if !self.snapshot.workspace_failures.contains_key(&agent) {
            return Ok(agent);
        }
        if !self.instructions_required {
            return Err(Error::Protocol("指令准备服务不可用".into()));
        }
        let owner = self.agent_of(agent)?.clone();
        let cancel = self.client.application().cancellation();
        let descendants = self.btw_descendants(owner.session);
        let result = self
            .freeze_instructions(owner.session, &owner.workspace, &cancel)
            .await;
        if let Err(error) = result {
            if let Error::WorkspaceUnavailable(diagnostic) = &error {
                self.refresh_workspace_failure(agent, &descendants, diagnostic);
            }
            return Err(error);
        }
        self.retry_btw_inheritance(owner.session, &descendants, &cancel)
            .await?;
        self.record_workspace_result(agent, None);
        for (_, child) in descendants {
            self.record_workspace_result(child.id, None);
        }
        self.publish(EventKind::Changed);
        Ok(agent)
    }

    fn btw_descendants(&self, root: Id) -> Vec<(Id, Agent)> {
        let mut sessions = BTreeSet::from([root]);
        self.ordered_btw_sessions()
            .into_iter()
            .filter_map(|(source, agent)| {
                let source = source?;
                (sessions.contains(&source) && sessions.insert(agent.session))
                    .then_some((source, agent))
            })
            .collect()
    }

    async fn retry_btw_inheritance(
        &mut self,
        root: Id,
        descendants: &[(Id, Agent)],
        cancel: &CancellationToken,
    ) -> Result<()> {
        let mut attempted = vec![root];
        for (source, agent) in descendants {
            attempted.push(agent.session);
            if let Err(error) = self
                .inherit_instructions(agent.session, *source, cancel)
                .await
            {
                for session in attempted.into_iter().rev() {
                    self.discard_instructions(session).await;
                }
                return Err(error);
            }
        }
        Ok(())
    }

    fn refresh_workspace_failure(
        &mut self,
        agent: Id,
        descendants: &[(Id, Agent)],
        diagnostic: &WorkspaceDiagnostic,
    ) {
        if self.snapshot.workspace_failures.get(&agent) == Some(diagnostic) {
            return;
        }
        self.record_workspace_result(agent, Some(diagnostic.clone()));
        for (_, child) in descendants {
            self.record_workspace_result(child.id, Some(diagnostic.clone()));
        }
        self.publish(EventKind::Changed);
    }

    pub(crate) fn admit_workspace_recovery(&mut self, run: Id) {
        let Some(agent) =
            self.snapshot.runs.get(&run).map(|record| record.agent)
        else {
            return;
        };
        if self.snapshot.workspace_recoveries.remove(&agent).is_some() {
            self.publish(EventKind::Changed);
        }
    }

    pub(crate) fn ensure_workspace_available(&self, agent: Id) -> Result<()> {
        match self.snapshot.workspace_failures.get(&agent) {
            Some(diagnostic) => {
                Err(Error::WorkspaceUnavailable(diagnostic.clone()))
            }
            None => Ok(()),
        }
    }
}

fn workspace_result(result: Result<()>) -> Result<WorkspaceResult> {
    match result {
        Ok(()) => Ok(None),
        Err(Error::WorkspaceUnavailable(diagnostic)) => Ok(Some(diagnostic)),
        Err(error) => Err(error),
    }
}
