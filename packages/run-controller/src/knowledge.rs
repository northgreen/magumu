//! 可信宿主的项目知识装配。模型不能提供principal或获得全权服务门面。
#[cfg(test)]
mod authority_tests;
mod background;
#[cfg(test)]
mod condition_tests;
pub mod conditions;
pub mod git;
#[cfg(test)]
#[path = "knowledge/group_visibility_tests.rs"]
mod group_visibility_tests;
mod model;
mod retained;
pub(crate) use retained::RetainedSources;
mod search;
mod settings;
#[cfg(test)]
mod settings_tests;
mod visibility;
pub(crate) use visibility::visible_entries;
pub mod semantic;
mod semantic_protocol;
mod semantic_search;
#[cfg(test)]
mod semantic_tests;
pub use semantic_search::{ArchiveHit, SearchPage};
pub(crate) mod tools;

use crate::*;
pub use background::KnowledgeBackground;
pub(crate) use background::{HistorianPrefix, HistorianTicket};
pub use settings::{KnowledgeSettings, MaintenanceModelBudget};

/// 可信宿主的维护与费用观测；不包含知识正文或原文凭据
#[derive(Clone, composition_compat::ComponentValue)]
#[component_value(name = "agent.knowledge_status", version = 2)]
pub struct KnowledgeStatus {
    /// 当前是否授予维护主体来源访问权
    pub enabled: bool,
    /// 配置的维护模型名
    pub model: String,
    /// 项目窗口预留与全库实际 usage
    pub spending: knowledge::SpendingStatus,
    /// 最近一次通道失败，不被另一成功通道清除
    pub last_error: Option<Error>,
    /// 各项工作独立开关及最近结果
    pub jobs: Vec<knowledge::JobStatus>,
}
use magumu_knowledge as knowledge;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::Path,
    rc::Rc,
};

#[derive(Default)]
struct Authority {
    searchers: RefCell<BTreeSet<String>>,
    originals: RefCell<BTreeMap<knowledge::SourceRef, knowledge::Original>>,
    grants: RefCell<BTreeMap<String, BTreeSet<knowledge::SourceRef>>>,
}
impl knowledge::SourceAuthority for Authority {
    fn permits(&self, principal: &str, source: &knowledge::SourceRef) -> bool {
        self.originals.borrow().contains_key(source)
            && self
                .grants
                .borrow()
                .get(principal)
                .is_some_and(|sources| sources.contains(source))
    }
}
/// LocalSet 内项目知识接线，区分共享事实主体与原文主体
#[derive(Clone)]
pub struct KnowledgeRuntime {
    pub(crate) capabilities: Rc<RefCell<crate::capability::Directory>>,
    source_cursor: Rc<std::cell::Cell<u64>>,
    semantic: Rc<RefCell<Option<semantic::SemanticRuntime>>>,
    maintenance_config: Rc<RefCell<knowledge::MaintenanceConfig>>,
    maintenance_error: Rc<RefCell<Option<Error>>>,
    maintenance_jobs: Rc<RefCell<Vec<knowledge::JobStatus>>>,
    /// 可信宿主使用的存储权威，不能直接暴露给模型
    pub store: knowledge::KnowledgeStore,
    project: knowledge::ProjectIdentity,
    authority: Rc<Authority>,
    retained: Rc<RefCell<RetainedSources>>,
}
impl KnowledgeRuntime {
    /// path由宿主选择state目录，绝不从模型参数读取。
    pub fn open(
        path: &Path,
        project: knowledge::ProjectIdentity,
    ) -> Result<Self> {
        let authority = Rc::new(Authority::default());
        let store = knowledge::KnowledgeStore::open(
            path,
            project.clone(),
            authority.clone(),
        )
        .map_err(bridge)?;
        let runtime = Self {
            capabilities: Rc::new(RefCell::new(
                crate::capability::Directory::new(&[])?,
            )),
            source_cursor: Default::default(),
            semantic: Default::default(),
            store,
            project,
            authority,
            retained: Default::default(),
            maintenance_error: Default::default(),
            maintenance_jobs: Default::default(),
            maintenance_config: Default::default(),
        };
        runtime.refresh_inventory()?;
        Ok(runtime)
    }
    /// 返回保留的最近维护通道失败，不读取模型正文或改变调度
    pub fn maintenance_error(&self) -> Option<Error> {
        self.maintenance_error.borrow().clone()
    }
    /// 采样费用与逐项状态，不触发维护；存储失败保留 Knowledge 错误
    pub fn status(&self) -> Result<KnowledgeStatus> {
        let config = self.maintenance_config.borrow();
        Ok(KnowledgeStatus {
            enabled: self.authority.grants.borrow().contains_key("maintenance"),
            model: config.model.clone(),
            spending: self
                .store
                .spending_status(config.window_ms, crate::now_ms())
                .map_err(bridge)?,
            last_error: self.maintenance_error(),
            jobs: self.maintenance_jobs.borrow().clone(),
        })
    }
    fn register(&self, mut original: knowledge::Original) -> Result<()> {
        original.payload = String::new();
        original.search_text = String::new();
        original.dependencies = Vec::new();
        let key = original.source.clone();
        self.authority.originals.borrow_mut().insert(key, original);
        Ok(())
    }
    fn refresh_inventory(&self) -> Result<()> {
        let (cursor, originals) = self
            .store
            .original_metadata_since(self.source_cursor.get())
            .map_err(bridge)?;
        for original in originals {
            self.register(original)?;
        }
        self.source_cursor.set(cursor);
        Ok(())
    }
    /// 可信用户的逻辑遗忘。墓碑同时阻断知识、原文预览、全文及未来重新摄取。
    /// Journal仍由其保留策略持有；不宣称SQLite页或备份的物理擦除。
    pub fn forget_source(&self, source: &knowledge::SourceRef) -> Result<()> {
        if !self.authority.originals.borrow().contains_key(source) {
            return Err(Error::Knowledge(knowledge::Error::NotFound));
        }
        self.authority
            .grants
            .borrow_mut()
            .insert("host:forget".into(), BTreeSet::from([source.clone()]));
        let result = self
            .store
            .delete_source("host:forget", source)
            .map_err(bridge);
        self.authority.grants.borrow_mut().remove("host:forget");
        result
    }
    /// 显式无损桥：项目域、part、call owner/slot均保留，不以callId替代身份。
    pub fn source(&self, source: &SourceRef) -> Result<knowledge::SourceRef> {
        Ok(knowledge::SourceRef {
            project: self.project.clone(),
            session: serde_json::to_string(&(
                source.project.clone(),
                source.session,
            ))?,
            message: source.message.to_string(),
            part: Some(serde_json::to_string(&source.part)?),
            call: source
                .call
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
            revision: 1,
            digest: format!("{:016x}", source.digest),
        })
    }
    /// 将同项目 revision=1 的知识来源无损转回 agent 稳定来源，不授予读取权限
    ///
    /// 跨项目/版本为 PermissionDenied，非法消息/分部/digest 为参数或编码错误
    pub fn agent_source(
        &self,
        source: &knowledge::SourceRef,
    ) -> Result<SourceRef> {
        if source.project != self.project || source.revision != 1 {
            return Err(Error::PermissionDenied("来源项目或revision".into()));
        }
        let (project, session) = serde_json::from_str(&source.session)?;
        Ok(SourceRef {
            project,
            session,
            message: source
                .message
                .parse()
                .map_err(|_| Error::InvalidArguments("来源message".into()))?,
            part: serde_json::from_str(
                source.part.as_deref().ok_or_else(|| {
                    Error::InvalidArguments("来源part".into())
                })?,
            )?,
            call: source
                .call
                .as_deref()
                .map(serde_json::from_str)
                .transpose()?,
            digest: u64::from_str_radix(&source.digest, 16)
                .map_err(|_| Error::InvalidArguments("来源digest".into()))?,
        })
    }
    /// 只能在Journal确认边界调用；被删除的来源永远不重新摄取。
    pub(crate) fn ingest(&self, snapshot: &Snapshot) -> Result<()> {
        self.refresh_inventory()?;
        for session in snapshot.sessions.values() {
            let Some(agent) =
                snapshot.agents.values().find(|a| a.session == session.id)
            else {
                continue;
            };
            for entry in &session.recovery.sources {
                let key = self.source(&entry.reference)?;
                if self.authority.originals.borrow().contains_key(&key) {
                    continue;
                }
                if self
                    .store
                    .source_deleted(&self.source(&entry.reference)?)
                    .map_err(bridge)?
                {
                    continue;
                }
                session
                    .recovery
                    .locate(&entry.reference, &session.messages)
                    .map_err(|error| Error::Protocol(format!("{error:?}")))?;
                let message = &session.messages[entry.ordinal];
                // 恢复副本保留精确分页能力，但不重新进入检索；血缘使遗忘覆盖副本。
                let context_result =
                    message.call_id.as_ref().is_some_and(|id| {
                        session.messages[..entry.ordinal].iter().rev().any(
                            |owner| {
                                owner.run == message.run
                                    && owner.calls.iter().any(|call| {
                                        &call.id == id
                                            && call.name.starts_with("ctx_")
                                    })
                            },
                        )
                    });
                let mut dependencies = Vec::new();
                if context_result
                    && let Ok(value) = serde_json::from_str(&message.content)
                {
                    collect_sources(&value, &mut dependencies);
                }
                let original = knowledge::Original {
                    dependencies,
                    search_text: if context_result {
                        String::new()
                    } else {
                        message.content.clone()
                    },
                    source: self.source(&entry.reference)?,
                    payload: serde_json::to_string(message)?,
                    owner: owner(&agent.workspace, agent.id),
                    task: message
                        .run
                        .and_then(|id| snapshot.runs.get(&id))
                        .map(|run| owner(&agent.workspace, run.task)),
                };
                match self.store.index_original(&original) {
                    Ok(()) => self.register(original)?,
                    Err(knowledge::Error::DeletedSource) => continue,
                    Err(error) => return Err(bridge(error)),
                }
            }
        }
        self.refresh_inventory()?;
        self.refresh(snapshot);
        Ok(())
    }
    /// 每个业务发布同步重算许可，撤销不等待下次模型请求或后台tick。
    /// current 明确是 Task ID；没有当前任务时才取最新 assigned 任务
    /// 共享证据只加到 facts 主体，不能把可读事实转换为其来源全文读取权
    fn group_source_allowed(
        &self,
        snapshot: &Snapshot,
        agent: Id,
        source: &knowledge::SourceRef,
    ) -> bool {
        let Ok(reference) = self.agent_source(source) else {
            return source.project == self.project
                && source.session == "git_commit";
        };
        let Some(session) = snapshot.sessions.get(&reference.session) else {
            return self.retained.borrow().allows(snapshot, agent, &reference);
        };
        let Some(entry) = session
            .recovery
            .sources
            .iter()
            .find(|entry| entry.reference.message == reference.message)
        else {
            return false;
        };
        snapshot.collaboration_source_allowed(agent, session.id, entry.ordinal)
    }

    /// Snapshot the indexed identities before submitting a metadata-only read.
    pub(crate) fn retained_source_candidates(
        &self,
        snapshot: &Snapshot,
    ) -> Vec<SourceRef> {
        self.authority
            .originals
            .borrow()
            .keys()
            .filter_map(|source| self.agent_source(source).ok())
            .filter(|source| !snapshot.sessions.contains_key(&source.session))
            .collect()
    }

    /// Replace evidence from the current Journal owner, then recompute grants.
    pub(crate) fn install_retained_sources(
        &self,
        snapshot: &Snapshot,
        retained: RetainedSources,
    ) {
        *self.retained.borrow_mut() = retained;
        self.refresh(snapshot);
    }

    pub(crate) fn refresh(&self, snapshot: &Snapshot) {
        self.retained.borrow_mut().discard_live(snapshot);
        let directory = self.capabilities.borrow();
        let mut grants = BTreeMap::new();
        let mut searchers = BTreeSet::new();
        let shared: BTreeSet<_> = self
            .store
            .project_evidence()
            .unwrap_or_default()
            .into_iter()
            .collect();
        let mut active = BTreeMap::new();
        for task in snapshot.executions() {
            if let Some(agent) = task.assigned {
                active
                    .entry(agent)
                    .and_modify(|id: &mut Id| *id = (*id).max(task.id))
                    .or_insert(task.id);
            }
        }
        for agent in snapshot.agents.values() {
            if let Some(task) = agent.current {
                active.insert(agent.id, task);
            }
        }
        for task in snapshot.executions() {
            let Some(agent) = task.assigned.and_then(|id| snapshot.subject(id))
            else {
                continue;
            };
            if active.get(&agent.id) != Some(&task.id) {
                continue;
            }
            let Some(role) = snapshot.roles.get(&agent.role) else {
                continue;
            };
            let tools = directory
                .resolve(role)
                .map(|selection| selection.names())
                .unwrap_or_default();
            if !["ctx_memory", "ctx_note", "ctx_search", "ctx_expand"]
                .iter()
                .any(|tool| tools.iter().any(|name| name == tool))
            {
                continue;
            }
            let allowed = self
                .authority
                .originals
                .borrow()
                .iter()
                .filter(|(_, original)| {
                    original.owner == owner(&agent.workspace, agent.id)
                        || original.task.as_ref()
                            == Some(&owner(&agent.workspace, task.id))
                })
                .filter(|(source, _)| {
                    self.group_source_allowed(snapshot, agent.id, source)
                })
                .map(|(key, _)| key.clone())
                .collect();
            let mut allowed: BTreeSet<knowledge::SourceRef> = allowed;
            // Git档案仍遵循原仓库检索许可；共享事实证据只授予事实门面。
            if tools.iter().any(|name| {
                matches!(name.as_str(), "ctx_search" | "ctx_memory")
            }) {
                allowed.extend(
                    self.authority
                        .originals
                        .borrow()
                        .iter()
                        .filter(|(_, original)| {
                            original.owner == "repository:git_commit"
                        })
                        .map(|(key, _)| key.clone()),
                );
                let mut facts = allowed.clone();
                facts.extend(
                    shared
                        .iter()
                        .filter(|source| {
                            self.group_source_allowed(
                                snapshot, agent.id, source,
                            )
                        })
                        .cloned(),
                );
                grants.insert(fact_principal(agent, task), facts);
            }
            grants.insert(principal(agent, task), allowed);
            if tools.iter().any(|tool| tool == "ctx_search") {
                searchers.insert(principal(agent, task));
                searchers.insert(fact_principal(agent, task));
            }
        }
        if self.authority.grants.borrow().contains_key("maintenance") {
            grants.insert(
                "maintenance".into(),
                self.authority.originals.borrow().keys().cloned().collect(),
            );
        }
        *self.authority.grants.borrow_mut() = grants;
        *self.authority.searchers.borrow_mut() = searchers;
    }
    pub(crate) fn maintenance_authority(&self, enabled: bool) {
        if enabled {
            self.authority.grants.borrow_mut().insert(
                "maintenance".into(),
                self.authority.originals.borrow().keys().cloned().collect(),
            );
        } else {
            self.authority.grants.borrow_mut().remove("maintenance");
        }
    }
}
fn owner(workspace: &Path, id: Id) -> String {
    format!("{}:{id}", ProjectIdentity::workspace(workspace).id)
}
/// 原文主体始终绑定工作区、agent 和本次任务；不会因事实共享扩大可见域
fn principal(agent: &Agent, task: &Execution) -> String {
    format!("{}:{}", owner(&agent.workspace, agent.id), task.id)
}
/// 独立事实主体仅用于知识条目及证据复核，不能用于 original/ctx_expand
fn fact_principal(agent: &Agent, task: &Execution) -> String {
    format!("{}:facts", principal(agent, task))
}
fn bridge(error: knowledge::Error) -> Error {
    Error::Knowledge(error)
}
fn collect_sources(
    value: &serde_json::Value,
    sources: &mut Vec<knowledge::SourceRef>,
) {
    if value.as_object().is_some_and(|fields| {
        fields.contains_key("project")
            && fields.contains_key("digest")
            && fields.contains_key("revision")
    }) && let Ok(source) =
        serde_json::from_value::<knowledge::SourceRef>(value.clone())
    {
        if !sources.contains(&source) {
            sources.push(source);
        }
        return;
    }
    match value {
        serde_json::Value::Object(fields) => {
            for field in fields.values() {
                collect_sources(field, sources);
            }
        }
        serde_json::Value::Array(values) => {
            for value in values {
                collect_sources(value, sources);
            }
        }
        _ => {}
    }
}

impl crate::coordinator::Engine {
    pub(crate) fn synchronize_sources(&mut self) -> Result<()> {
        for agent in self.snapshot.agents.values() {
            let session = self
                .snapshot
                .sessions
                .get_mut(&agent.session)
                .ok_or(Error::Interrupted)?;
            if session.recovery.project.id.is_empty() {
                session.recovery.project =
                    ProjectIdentity::session_workspace(&agent.workspace);
            }
        }
        if crate::journal::register_appended_sources(&mut self.snapshot)? {
            self.publish(EventKind::Changed);
        }
        Ok(())
    }
}
