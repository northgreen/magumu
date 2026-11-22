use crate::*;
use composition_compat::{ComponentValue, component_interface};
use std::rc::Rc;

#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.memory_command", version = 1)]
pub enum MemoryCommand {
    Write(Draft),
    Update {
        id: u64,
        revision: u64,
        draft: Draft,
    },
    Archive {
        id: u64,
        revision: u64,
    },
    Merge {
        originals: Vec<(u64, u64)>,
        draft: Draft,
    },
    Get(u64),
}
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.note_command", version = 1)]
pub enum NoteCommand {
    Write(Draft),
    Update {
        id: u64,
        revision: u64,
        draft: Draft,
    },
    Dismiss {
        id: u64,
        revision: u64,
    },
    Read {
        state: Option<EntryState>,
    },
}

/// principal是宿主授予的服务能力，不接受模型传来的身份字符串
/// 不同读取范围应装配不同服务身份/受限目录，不能把管理员门面授予模型
#[derive(composition_host::Component)]
pub struct KnowledgeService {
    #[input]
    pub store: KnowledgeStore,
    #[input]
    pub principal: String,
    #[input]
    pub embedding: Option<Rc<dyn Embedding>>,
    #[input]
    pub reranker: Option<Rc<dyn Reranker>>,
}

#[component_interface(namespace = "agent", name = "knowledge", version = 1)]
impl KnowledgeService {
    pub fn ctx_memory(&self, command: MemoryCommand) -> composition_compat::Result<Result<Entry>> {
        Ok(self.memory(command))
    }
    pub fn ctx_note(&self, command: NoteCommand) -> composition_compat::Result<Result<Vec<Entry>>> {
        Ok(self.note(command))
    }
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
                self.store
                    .transition(&self.principal, id, revision, EntryState::Archived)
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
                self.store
                    .transition(&self.principal, id, revision, EntryState::Dismissed)?
            }
            NoteCommand::Read { state } => {
                return Ok(self
                    .store
                    .list(&self.principal)?
                    .into_iter()
                    .filter(|entry| matches!(entry.kind, EntryKind::Note { .. }))
                    .filter(|entry| state.as_ref().is_none_or(|value| *value == entry.state))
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
