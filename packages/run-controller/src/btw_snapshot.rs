//! btw 快照的本地来源重绑定和父来源实时约束。
use crate::coordinator::Engine;
use crate::*;
use magumu_knowledge::Error as KnowledgeError;
#[cfg(test)]
#[path = "btw_snapshot_tests.rs"]
mod tests;

/// 克隆派生账本并显式重绑定所有本地引用，物化缓存重新构建。
pub(crate) fn fork_recovery(
    parent: &Session,
    session: Id,
) -> Result<RecoveryState> {
    let mut recovery = parent.recovery.clone();
    recovery
        .synchronize(parent.id, &parent.messages)
        .map_err(source_error)?;
    for entry in &mut recovery.sources {
        entry.reference.session = session;
    }
    for operation in &mut recovery.operations {
        operation.source.session = session;
    }
    for compartment in &mut recovery.compartments {
        for source in &mut compartment.sources {
            source.session = session;
        }
    }
    recovery.materialized = None;
    recovery.tool_selection = Default::default();
    recovery.knowledge_publications.clear();
    Ok(recovery)
}

fn source_error(error: RecoveryError) -> Error {
    match error {
        RecoveryError::SourceDeleted => {
            Error::Knowledge(KnowledgeError::DeletedSource)
        }
        error => Error::Protocol(format!("btw snapshot: {error:?}")),
    }
}

/// 恢复边界核对父会话归属与逐项映射，防止快照引用其他会话。
pub(crate) fn validate_mapping(
    snapshot: &Snapshot,
    domain: &crate::subagent::Domain,
) -> Result<()> {
    let parent = domain
        .owner_session
        .or_else(|| {
            domain
                .owner_agent
                .and_then(|agent| snapshot.subject(agent).map(|a| a.session))
                .or_else(|| {
                    domain
                        .parent_run
                        .and_then(|id| snapshot.runs.get(&id))
                        .and_then(|run| {
                            snapshot.run_sessions.get(&run.id).copied().or_else(
                                || {
                                    snapshot
                                        .subject(run.agent)
                                        .map(|a| a.session)
                                },
                            )
                        })
                })
        })
        .ok_or_else(|| Error::Configuration("btw 父会话缺失".into()))?;
    let local = &snapshot
        .sessions
        .get(&domain.agent.session)
        .ok_or_else(|| Error::Configuration("btw 子会话缺失".into()))?
        .recovery
        .sources;
    for (ordinal, source) in domain.parent_sources.iter().enumerate() {
        let valid = source.session == parent
            && local.get(ordinal).is_some_and(|entry| {
                let mut expected = source.clone();
                expected.session = domain.agent.session;
                entry.ordinal == ordinal && entry.reference == expected
            });
        if !valid {
            return Err(Error::Configuration("btw 快照来源映射无效".into()));
        }
    }
    let task = snapshot
        .internal_executions
        .get(&domain.task)
        .ok_or_else(|| Error::Configuration("btw 子任务缺失".into()))?;
    if task.ceiling.as_ref().is_none_or(|ceiling| {
        ceiling.write || ceiling.execute || ceiling.manage
    }) {
        return Err(Error::Configuration("btw 只读上限无效".into()));
    }
    Ok(())
}

impl Engine {
    /// 后续查询沿真实父来源检查墓碑，临时索引只用于读取定位。
    pub(crate) fn btw_recent_messages(
        &self,
        session: Id,
    ) -> Result<Vec<serde_json::Value>> {
        let state = self
            .snapshot
            .sessions
            .get(&session)
            .ok_or(Error::Cancelled)?;
        let mut recovery = state.recovery.clone();
        recovery
            .synchronize(session, &state.messages)
            .map_err(source_error)?;
        let mut messages = vec![];
        for entry in recovery.sources.iter().rev() {
            let source = &entry.reference;
            if recovery.deleted_sources.contains(&source.message) {
                continue;
            }
            if let Some(runtime) = &self.knowledge
                && runtime
                    .store
                    .source_deleted(&runtime.source(source)?)
                    .map_err(Error::Knowledge)?
            {
                continue;
            }
            let ordinal = recovery
                .locate(source, &state.messages)
                .map_err(source_error)?;
            let message = &state.messages[ordinal];
            messages.push(serde_json::json!({
                "role": message.role,
                "text": message.content.chars().take(1024).collect::<String>(),
            }));
            if messages.len() == 8 {
                break;
            }
        }
        Ok(messages)
    }

    /// 本地快照原文有独立身份；父来源仍决定其可见性。
    pub(crate) fn check_btw_sources(&self, run: Id) -> Result<()> {
        let Some(domain) = self
            .snapshot
            .subagents
            .get(&run)
            .filter(|domain| domain.read_only)
        else {
            return Ok(());
        };
        self.ensure_workspace_available(domain.agent.id)?;
        if let Some(owner) = domain.owner_agent {
            self.ensure_workspace_available(owner)?;
        }
        if let Some(session) = domain.owner_session {
            let owner = domain
                .owner_agent
                .and_then(|id| self.snapshot.subject(id))
                .ok_or(Error::Cancelled)?;
            if owner.session != session {
                return Err(Error::Cancelled);
            }
        }
        let child = self.session_of(domain.agent.session)?;
        for source in &domain.parent_sources {
            let parent = self
                .snapshot
                .sessions
                .get(&source.session)
                .ok_or(Error::Cancelled)?;
            if child.recovery.deleted_sources.contains(&source.message) {
                continue;
            }
            parent
                .recovery
                .locate(source, &parent.messages)
                .map_err(source_error)?;
            if let Some(runtime) = &self.knowledge {
                let source = runtime.source(source)?;
                if runtime
                    .store
                    .source_deleted(&source)
                    .map_err(Error::Knowledge)?
                {
                    return Err(Error::Knowledge(
                        KnowledgeError::DeletedSource,
                    ));
                }
            }
        }
        Ok(())
    }

    /// 父墓碑先传播到本地映射，物化前生效；原文和稳定 ID 保留。
    pub(crate) fn refresh_btw_sources(&mut self, run: Id) -> Result<()> {
        let Some(domain) = self
            .snapshot
            .subagents
            .get(&run)
            .filter(|domain| domain.read_only)
        else {
            return Ok(());
        };
        let session = domain.agent.session;
        let mut deleted = vec![];
        for source in &domain.parent_sources {
            let parent = self
                .snapshot
                .sessions
                .get(&source.session)
                .ok_or(Error::Cancelled)?;
            let local =
                parent.recovery.deleted_sources.contains(&source.message);
            let archived = if let Some(runtime) = &self.knowledge {
                runtime
                    .store
                    .source_deleted(&runtime.source(source)?)
                    .map_err(Error::Knowledge)?
            } else {
                false
            };
            if local || archived {
                deleted.push(source.message);
            }
        }
        let child = self.snapshot.sessions.get_mut(&session).unwrap();
        for message in deleted {
            if !child.recovery.deleted_sources.contains(&message) {
                child.recovery.deleted_sources.push(message);
                child.recovery.materialized = None;
                child.context_revision += 1;
            }
        }
        self.check_btw_sources(run)
    }
}
