//! 耗时语义工作不在Coordinator收键循环内执行；输出前重新检查来源和内容CAS。
use super::*;
use composition_compat::ComponentValue;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.archive_hit", version = 1)]
pub struct ArchiveHit {
    pub source: knowledge::SourceRef,
    pub agent_source: Option<SourceRef>,
    pub kind: String,
    pub preview: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.search_page", version = 1)]
pub struct SearchPage {
    pub entries: Vec<knowledge::Entry>,
    pub hits: Vec<ArchiveHit>,
    pub next_offset: Option<u64>,
}
impl SearchPage {
    pub(super) fn filter_sources(&mut self, sources: &[String]) {
        if sources.is_empty() {
            return;
        }
        self.hits.retain(|hit| sources.contains(&hit.kind));
        self.entries.retain(|entry| {
            sources.iter().any(|kind| {
                kind == match &entry.kind {
                    knowledge::EntryKind::Memory(_) => "memory",
                    knowledge::EntryKind::Note { .. } => "note",
                    knowledge::EntryKind::Primer { .. } => "primer",
                }
            })
        });
    }
}
impl KnowledgeRuntime {
    pub(super) fn start_semantic(
        &self,
        principal: String,
        query: String,
        limit: u32,
        scope: String,
        mut page: SearchPage,
        selected: Vec<String>,
    ) -> crate::runner::Authorization {
        let runtime = self.clone();
        let semantic = self.semantic.borrow().clone().unwrap();
        let (mut tx, rx) = tokio::sync::oneshot::channel();
        tokio::task::spawn_local(async move {
            let cancel = semantic.application.cancellation().child_token();
            let work = runtime.semantic_search(
                &semantic,
                &principal,
                knowledge::SearchQuery {
                    text: query,
                    limit,
                    visible: vec![],
                },
                scope,
                &mut page,
                cancel.clone(),
            );
            let result = tokio::select! {
                biased;
                _ = tx.closed() => { cancel.cancel(); return; }
                result = work => result,
            };
            cancel.cancel();
            page.filter_sources(&selected);
            let _ = tx.send(result.map(|()| crate::components::policy::Answer::Knowledge { page }));
        });
        crate::runner::Authorization::Pending(rx)
    }
    async fn semantic_search(
        &self,
        semantic: &semantic::SemanticRuntime,
        principal: &str,
        query: knowledge::SearchQuery,
        scope: String,
        page: &mut SearchPage,
        cancel: CancellationToken,
    ) -> Result<()> {
        self.check_search(principal)?;
        if let Some(config) = &semantic.config.embedding {
            let binding = semantic
                .application
                .provider(&config.interface)
                .await
                .map_err(|error| Error::Protocol(error.to_string()))?;
            let identity = knowledge::VectorIdentity {
                model: format!("{}:{}:{binding:?}", config.provider, config.model),
                dimensions: config.dimensions,
                generation: config.generation,
            };
            // 单次工作至多100条，剩余条目下次显式检索继续；不在draw后台悄悄付费。
            for entry in self
                .store
                .vector_candidates(principal, &identity, Some(&scope))
                .map_err(bridge)?
            {
                if !matches!(
                    entry.state,
                    knowledge::EntryState::Active
                        | knowledge::EntryState::Pending
                        | knowledge::EntryState::Ready
                ) || matches!(&entry.kind, knowledge::EntryKind::Note { session, .. } if session.as_ref() != Some(&scope))
                {
                    continue;
                }
                if !self
                    .store
                    .get(principal, entry.id)
                    .is_ok_and(|now| now == entry)
                {
                    continue;
                }
                if self
                    .store
                    .has_vector(entry.id, entry.revision, &identity)
                    .map_err(bridge)?
                {
                    continue;
                }
                let reply = semantic
                    .embed_checked(
                        &self.store,
                        config,
                        entry.content.clone(),
                        cancel.clone(),
                        || {
                            self.check_search(principal)?;
                            self.check_entry(principal, &entry)
                        },
                    )
                    .await?;
                self.same_provider(semantic, &config.interface, binding)
                    .await?;
                self.check_search(principal)?;
                let vector: Vec<_> = reply.vector.into_iter().map(|value| value as f32).collect();
                self.store
                    .index_vector(principal, entry.id, entry.revision, &identity, &vector)
                    .map_err(bridge)?;
            }
            let reply = semantic
                .embed_checked(
                    &self.store,
                    config,
                    query.text.clone(),
                    cancel.clone(),
                    || self.check_search(principal),
                )
                .await?;
            self.same_provider(semantic, &config.interface, binding)
                .await?;
            let vector = reply.vector.into_iter().map(|value| value as f32).collect();
            page.entries = self
                .store
                .search_vector_async(principal, query.clone(), identity, vector, cancel.clone())
                .await
                .map_err(bridge)?
                .into_iter()
                .map(|hit| hit.entry)
                .collect();
            self.same_provider(semantic, &config.interface, binding)
                .await?;
        }
        page.entries.retain(|entry| {
            !matches!(&entry.kind,
            knowledge::EntryKind::Note { session, .. } if session.as_ref() != Some(&scope))
        });
        if let Some(config) = &semantic.config.rerank
            && !page.entries.is_empty()
        {
            page.entries.retain(|entry| {
                self.store
                    .get(principal, entry.id)
                    .is_ok_and(|now| now == *entry)
            });
            let binding = semantic
                .application
                .provider(&config.interface)
                .await
                .map_err(|error| Error::Protocol(error.to_string()))?;
            let documents = page
                .entries
                .iter()
                .map(|entry| entry.content.clone())
                .collect();
            let reply = semantic
                .rerank_checked(&self.store, config, query.text, documents, cancel, || {
                    self.check_search(principal)?;
                    for entry in &page.entries {
                        self.check_entry(principal, entry)?;
                    }
                    Ok(())
                })
                .await?;
            self.same_provider(semantic, &config.interface, binding)
                .await?;
            page.entries = reply
                .order
                .iter()
                .map(|index| page.entries[*index as usize].clone())
                .collect();
        }
        page.entries.retain(|entry| {
            self.store
                .get(principal, entry.id)
                .is_ok_and(|now| now == *entry)
        });
        page.hits
            .retain(|hit| self.store.original(principal, &hit.source).is_ok());
        self.check_search(principal)?;
        Ok(())
    }
    async fn same_provider(
        &self,
        semantic: &semantic::SemanticRuntime,
        interface: &str,
        binding: Option<composition_core::BindingId>,
    ) -> Result<()> {
        if semantic
            .application
            .provider(interface)
            .await
            .map_err(|error| Error::Protocol(error.to_string()))?
            != binding
        {
            return Err(Error::Knowledge(knowledge::Error::Conflict));
        }
        Ok(())
    }
    fn check_entry(&self, principal: &str, entry: &knowledge::Entry) -> Result<()> {
        let current = self.store.get(principal, entry.id).map_err(bridge)?;
        if current != *entry {
            return Err(Error::Knowledge(knowledge::Error::Conflict));
        }
        Ok(())
    }
    fn check_search(&self, principal: &str) -> Result<()> {
        if !self.authority.searchers.borrow().contains(principal)
            || !self.authority.grants.borrow().contains_key(principal)
        {
            return Err(Error::Knowledge(knowledge::Error::Denied));
        }
        Ok(())
    }
}
