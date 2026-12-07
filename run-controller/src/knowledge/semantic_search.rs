//! 耗时语义工作不在Coordinator收键循环内执行；输出前重新检查来源和内容CAS。
use super::*;
use composition_compat::ComponentValue;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

/// 实时原文授权后的档案命中，preview 不作为全文能力凭据
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.archive_hit", version = 1)]
pub struct ArchiveHit {
    /// 知识档案的完整来源身份
    pub source: knowledge::SourceRef,
    /// 会话档案可无损转回的 agent 来源，Git 档案为 None
    pub agent_source: Option<SourceRef>,
    /// 档案来源类别标签
    pub kind: String,
    /// 有界正文预览
    pub preview: String,
}
/// 已授权、已排除当前可见内容的检索页；事实和原文使用不同主体
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.search_page", version = 1)]
pub struct SearchPage {
    /// 可共享事实/意图/问答条目
    pub entries: Vec<knowledge::Entry>,
    /// 当前原文主体可读的档案命中
    pub hits: Vec<ArchiveHit>,
    /// 有更多结果时的下一偏移
    pub next_offset: Option<u64>,
}
impl KnowledgeRuntime {
    pub(super) fn start_semantic(
        &self,
        principal: String,
        original_principal: String,
        search: knowledge::SearchQuery,
        mut page: SearchPage,
        page_size: usize,
    ) -> crate::runner::Authorization {
        let runtime = self.clone();
        let semantic = self.semantic.borrow().clone().unwrap();
        let (mut tx, rx) = tokio::sync::oneshot::channel();
        tokio::task::spawn_local(async move {
            let cancel = semantic.application.cancellation().child_token();
            let offset = search.offset as usize;
            let work = runtime.semantic_search(
                &semantic,
                &principal,
                &original_principal,
                search,
                &mut page,
                cancel.clone(),
            );
            let result = tokio::select! {
                biased;
                _ = tx.closed() => { cancel.cancel(); return; }
                result = work => result,
            };
            cancel.cancel();
            let _ = tx.send(result.map(|()| {
                if page.entries.len() > page_size {
                    page.next_offset = Some((offset + page_size) as u64);
                    page.entries.truncate(page_size);
                }
                crate::components::policy::Answer::Knowledge { page }
            }));
        });
        crate::runner::Authorization::Pending(rx)
    }
    /// principal 是事实主体，original_principal 只负责档案预览复核
    /// 每个远端 await 前授权、返回后核对 Provider 绑定和条目 CAS，再发布派生索引
    async fn semantic_search(
        &self,
        semantic: &semantic::SemanticRuntime,
        principal: &str,
        original_principal: &str,
        query: knowledge::SearchQuery,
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
                model: format!(
                    "{}:{}:{binding:?}",
                    config.provider, config.model
                ),
                dimensions: config.dimensions,
                generation: config.generation,
            };
            // 单次工作至多100条，剩余条目下次显式检索继续；不在draw后台悄悄付费。
            for entry in self
                .store
                .vector_candidates_selected(
                    principal,
                    &identity,
                    query.selection.note_scope.as_deref(),
                    &query,
                )
                .map_err(bridge)?
            {
                if !matches!(
                    entry.state,
                    knowledge::EntryState::Active
                        | knowledge::EntryState::Pending
                        | knowledge::EntryState::Ready
                ) {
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
                let vector: Vec<_> = reply
                    .vector
                    .into_iter()
                    .map(|value| value as f32)
                    .collect();
                self.store
                    .index_vector(
                        principal,
                        entry.id,
                        entry.revision,
                        &identity,
                        &vector,
                    )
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
            let vector =
                reply.vector.into_iter().map(|value| value as f32).collect();
            page.entries = self
                .store
                .search_vector_async(
                    principal,
                    query.clone(),
                    identity,
                    vector,
                    cancel.clone(),
                )
                .await
                .map_err(bridge)?
                .into_iter()
                .map(|hit| hit.entry)
                .collect();
            self.same_provider(semantic, &config.interface, binding)
                .await?;
        }
        page.entries.retain(|entry| {
            query.selection.permits(entry) && !query.visible.contains(&entry.id)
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
                .rerank_checked(
                    &self.store,
                    config,
                    query.text,
                    documents,
                    cancel,
                    || {
                        self.check_search(principal)?;
                        for entry in &page.entries {
                            self.check_entry(principal, entry)?;
                        }
                        Ok(())
                    },
                )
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
        page.hits.retain(|hit| {
            self.store.original(original_principal, &hit.source).is_ok()
        });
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
    fn check_entry(
        &self,
        principal: &str,
        entry: &knowledge::Entry,
    ) -> Result<()> {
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
