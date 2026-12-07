//! 宿主绑定 principal 的知识门面；组件传输错误与内层知识错误分层返回
use crate::*;
use composition_compat::{ComponentValue, component_interface};
use std::rc::Rc;

#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.memory_command", version = 1)]
/// 事实命令，更新及合并必须携带预期修订以防覆盖并发写入
pub enum MemoryCommand {
    /// 发布新的事实草稿
    Write(Draft),
    /// 原子更新指定事实
    Update {
        /// 事实 ID
        id: u64,
        /// 预期当前修订
        revision: u64,
        /// 新正文、分类及证据
        draft: Draft,
    },
    /// 将事实移出活跃检索
    Archive {
        /// 事实 ID
        id: u64,
        /// 预期当前修订
        revision: u64,
    },
    /// 发布新事实并将旧事实原子标为 Superseded
    Merge {
        /// 旧事实的 (ID, revision)
        originals: Vec<(u64, u64)>,
        /// 合并后的事实和证据
        draft: Draft,
    },
    /// 按 ID 实时授权读取事实
    Get(u64),
}
/// 意图命令；读取只返回 principal 当前可见的 note
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.note_command", version = 1)]
pub enum NoteCommand {
    /// 发布新的意图
    Write(Draft),
    /// 更新意图并重置条件状态
    Update {
        /// 意图 ID
        id: u64,
        /// 预期当前修订
        revision: u64,
        /// 新意图正文、作用域、条件及证据
        draft: Draft,
    },
    /// 结束意图
    Dismiss {
        /// 意图 ID
        id: u64,
        /// 预期当前修订
        revision: u64,
    },
    /// 列出可读意图
    Read {
        /// None 返回所有状态，否则只返回指定状态
        state: Option<EntryState>,
    },
}

/// principal是宿主授予的服务能力，不接受模型传来的身份字符串
/// 不同读取范围应装配不同服务身份/受限目录，不能把管理员门面授予模型
#[derive(composition_host::Component)]
pub struct KnowledgeService {
    /// 本项目的同步存储权威
    #[input]
    pub store: KnowledgeStore,
    /// 宿主授予的调用主体，不从 command 或 query 接收
    #[input]
    pub principal: String,
    /// 显式启用的同步向量实现，None 只做本地词法检索
    #[input]
    pub embedding: Option<Rc<dyn Embedding>>,
    /// 显式启用的候选重排实现
    #[input]
    pub reranker: Option<Rc<dyn Reranker>>,
}

#[component_interface(namespace = "agent", name = "knowledge", version = 1)]
impl KnowledgeService {
    /// 执行事实命令；内层保留 Invalid/Conflict/Denied/DeletedSource 等错误
    pub fn ctx_memory(
        &self,
        command: MemoryCommand,
    ) -> composition_compat::Result<Result<Entry>> {
        Ok(self.memory(command))
    }
    /// 执行意图命令；写入返回单条列表，读取按可见性及 state 筛选
    pub fn ctx_note(
        &self,
        command: NoteCommand,
    ) -> composition_compat::Result<Result<Vec<Entry>>> {
        Ok(self.note(command))
    }
    /// 在绑定主体下融合查询；外部重排后再次核对版本和权限
    pub fn ctx_search(
        &self,
        query: SearchQuery,
    ) -> composition_compat::Result<Result<Vec<SearchHit>>> {
        Ok(self.store.search(
            &self.principal,
            query,
            self.embedding.as_deref(),
            self.reranker.as_deref(),
        ))
    }
}

impl KnowledgeService {
    fn memory(&self, command: MemoryCommand) -> Result<Entry> {
        match command {
            MemoryCommand::Write(draft) => {
                require_memory(&draft.kind)?;
                self.store.write(&self.principal, draft)
            }
            MemoryCommand::Update {
                id,
                revision,
                draft,
            } => {
                require_memory(&draft.kind)?;
                self.store.update(&self.principal, id, revision, draft)
            }
            MemoryCommand::Archive { id, revision } => {
                require_memory(&self.store.get(&self.principal, id)?.kind)?;
                self.store.transition(
                    &self.principal,
                    id,
                    revision,
                    EntryState::Archived,
                )
            }
            MemoryCommand::Merge { originals, draft } => {
                self.store.merge(&self.principal, originals, draft)
            }
            MemoryCommand::Get(id) => {
                let entry = self.store.get(&self.principal, id)?;
                require_memory(&entry.kind)?;
                Ok(entry)
            }
        }
    }
    fn note(&self, command: NoteCommand) -> Result<Vec<Entry>> {
        let entry = match command {
            NoteCommand::Write(draft) => {
                require_note(&draft.kind)?;
                self.store.write(&self.principal, draft)?
            }
            NoteCommand::Update {
                id,
                revision,
                draft,
            } => {
                require_note(&draft.kind)?;
                self.store.update(&self.principal, id, revision, draft)?
            }
            NoteCommand::Dismiss { id, revision } => {
                require_note(&self.store.get(&self.principal, id)?.kind)?;
                self.store.transition(
                    &self.principal,
                    id,
                    revision,
                    EntryState::Dismissed,
                )?
            }
            NoteCommand::Read { state } => {
                return Ok(self
                    .store
                    .list(&self.principal)?
                    .into_iter()
                    .filter(|entry| {
                        matches!(entry.kind, EntryKind::Note { .. })
                    })
                    .filter(|entry| {
                        state.as_ref().is_none_or(|value| *value == entry.state)
                    })
                    .collect());
            }
        };
        Ok(vec![entry])
    }
}
fn require_memory(kind: &EntryKind) -> Result<()> {
    if !matches!(kind, EntryKind::Memory(_)) {
        return Err(Error::Invalid("ctx_memory仅接受事实".into()));
    }
    Ok(())
}
fn require_note(kind: &EntryKind) -> Result<()> {
    if !matches!(kind, EntryKind::Note { .. }) {
        return Err(Error::Invalid("ctx_note仅接受意图".into()));
    }
    Ok(())
}
