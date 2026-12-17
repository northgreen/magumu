//! 模型工具JSON边缘；所有选择器共用稳定来源与实时授权，不删除原文。
use super::{Authorization, context_selection::*};
use crate::coordinator::Engine;
use crate::*;
use serde_json::{Value, json};

impl Engine {
    pub(crate) fn context_tool(
        &mut self,
        run: Id,
        agent: &Agent,
        task: &Execution,
        name: &str,
        args: Value,
    ) -> Result<Authorization> {
        if self.is_knowledge_expand(name, &args) {
            return self.knowledge_expand(agent, task, &args, None);
        }
        if let Some(runtime) = &self.knowledge {
            runtime.ingest(&self.snapshot)?;
            if name == "ctx_search" {
                return self.knowledge_search(run, agent, task, args);
            }
        }
        self.apply_context_selector(agent, task, name, &args, None)
    }

    pub(crate) fn cold_context_selector(
        &self,
        name: &str,
        args: &Value,
    ) -> Option<Id> {
        if !self.client.uses_cold_sessions() {
            return None;
        }
        if self.is_knowledge_expand(name, args) {
            return self
                .knowledge_expand_session(args)
                .filter(|id| !self.snapshot.sessions.contains_key(id));
        }
        let local_selector = match name {
            "ctx_search" => self.knowledge.is_none(),
            "ctx_expand" => args.get("drop").is_none(),
            _ => false,
        };
        if !local_selector {
            return None;
        }
        args["session"]
            .as_u64()
            .filter(|id| !self.snapshot.sessions.contains_key(id))
    }

    fn is_knowledge_expand(&self, name: &str, args: &Value) -> bool {
        self.knowledge.is_some()
            && name == "ctx_expand"
            && args.get("source").is_some()
    }

    pub(crate) async fn load_authorized_context_selector(
        &self,
        agent: &Agent,
        task: &Execution,
        name: &str,
        args: &Value,
        id: Id,
    ) -> Result<Session> {
        if self.is_knowledge_expand(name, args) {
            self.check_knowledge_expand(agent, task, args)?;
        }
        self.load_context_selector(id).await
    }

    pub(crate) fn apply_prepared_context_selector(
        &mut self,
        agent: &Agent,
        task: &Execution,
        name: &str,
        args: &Value,
        retained: Result<Session>,
    ) -> Result<Authorization> {
        if self.is_knowledge_expand(name, args) {
            return self.knowledge_expand(agent, task, args, Some(retained));
        }
        self.apply_context_selector(agent, task, name, args, Some(retained?))
    }

    async fn load_context_selector(&self, id: Id) -> Result<Session> {
        use crate::components::journal::session_load::{
            EXPORT, RetainedSessions,
        };
        let app = self.client.application();
        let scope = app
            .scope_root("context.selector.retained", vec![EXPORT.into()])
            .await
            .map_err(context_storage_error)?;
        let result = async {
            let retained = RetainedSessions::bind(scope.context()).await?;
            retained
                .load(id)
                .await?
                .filter(|session| session.id == id)
                .ok_or_else(|| Error::Unknown("context session".into()))
        }
        .await;
        let cleanup = scope.close().await.map_err(context_storage_error);
        result.and_then(|session| cleanup.map(|_| session))
    }

    fn apply_context_selector(
        &mut self,
        agent: &Agent,
        task: &Execution,
        name: &str,
        args: &Value,
        retained: Option<Session>,
    ) -> Result<Authorization> {
        let session_id = args["session"].as_u64().unwrap_or(agent.session);
        if name == "ctx_reduce" && session_id != agent.session {
            return Err(Error::PermissionDenied(
                "cannot stamp another session".into(),
            ));
        }
        if name != "ctx_reduce" && args.get("drop").is_some() {
            return Err(Error::InvalidArguments(
                "drop仅供ctx_reduce使用".into(),
            ));
        }
        let session = self
            .snapshot
            .sessions
            .get(&session_id)
            .or(retained.as_ref())
            .ok_or_else(|| Error::Unknown("context session".into()))?;
        if name == "ctx_search" {
            return self.local_context_search(agent, task, session, args);
        }
        let (recovery, output) =
            self.prepare_context_change(agent, task, session, name, args)?;
        self.commit_context_recovery(session_id, retained, recovery, 1);
        Ok(Authorization::Special(output))
    }

    pub(crate) fn commit_context_recovery(
        &mut self,
        session_id: Id,
        retained: Option<Session>,
        recovery: RecoveryState,
        revision_delta: u64,
    ) {
        let session = match self.snapshot.sessions.entry(session_id) {
            std::collections::btree_map::Entry::Occupied(entry) => {
                entry.into_mut()
            }
            std::collections::btree_map::Entry::Vacant(entry) => {
                let retained = retained.expect("selected retained session");
                // The source ledger and bodies are already durable; backfill
                // detection still handles any unindexed legacy messages.
                if let Some(bases) = &mut self.queued_message_bases {
                    bases.insert(session_id, retained.messages.len());
                    self.queued_source_heads
                        .insert(session_id, retained.recovery.sources.len());
                }
                entry.insert(retained)
            }
        };
        session.recovery = recovery;
        session.context_revision += revision_delta;
        self.publish(EventKind::Changed);
    }

    /// Stage recovery changes against the selected source before publication.
    fn prepare_context_change(
        &self,
        agent: &Agent,
        task: &Execution,
        session: &Session,
        name: &str,
        args: &Value,
    ) -> Result<(RecoveryState, Value)> {
        let selection = Selection::parse(session, args)?;
        // 全范围先授权和检查墓碑；字符页未覆盖的后续来源也不能绕过。
        for source in &selection.sources {
            let ordinal = session
                .recovery
                .locate(source, &session.messages)
                .map_err(recovery_error)?;
            if !self.context_source_allowed(agent, task, session, ordinal) {
                return Err(Error::PermissionDenied("context source".into()));
            }
            if let Some(runtime) = &self.knowledge {
                let reference = runtime.source(source)?;
                if runtime
                    .store
                    .source_deleted(&reference)
                    .map_err(Error::Knowledge)?
                {
                    return Err(Error::Knowledge(
                        magumu_knowledge::Error::DeletedSource,
                    ));
                }
            }
        }
        // 候选账本保证批量失败原子性，失败不留下半组pending或恢复保护。
        let mut recovery = session.recovery.clone();
        let output = if name == "ctx_reduce" {
            let operations = selection
                .sources
                .into_iter()
                .map(|source| {
                    recovery
                        .reduce(
                            &session.messages,
                            source,
                            session.context_revision,
                        )
                        .map_err(recovery_error)
                })
                .collect::<Result<Vec<_>>>()?;
            if operations.len() == 1 && args.get("drop").is_none() {
                // 保留单项回执外形，值仍为原有Result序列化形态。
                json!({"operation":{"Ok":operations[0]},"stats":recovery.stats})
            } else {
                json!({"operations":operations,"stats":recovery.stats})
            }
        } else if name == "ctx_expand" {
            let range = recovery
                .expand_range(
                    &session.messages,
                    &selection.sources[0],
                    selection.sources.len(),
                    page_number(args, "offset", 0)?,
                    page_number(args, "limit", 4096)?,
                )
                .map_err(recovery_error)?;
            for page in &range.pages {
                recovery
                    .restore(&page.source, &session.messages)
                    .map_err(recovery_error)?;
            }
            json!({"page":{"Ok":range}})
        } else {
            return Err(Error::Unknown("context tool".into()));
        };
        Ok((recovery, output))
    }

    fn local_context_search(
        &self,
        agent: &Agent,
        task: &Execution,
        session: &Session,
        args: &Value,
    ) -> Result<Authorization> {
        let range = crate::context_query::DateRange::parse(args)?;
        let offset = page_number(args, "offset", 0)?;
        let limit = page_number(args, "limit", 10)?;
        if offset > 10000 || !(1..=50).contains(&limit) {
            return Err(Error::InvalidArguments(
                "搜索分页上限offset=10000/limit=50".into(),
            ));
        }
        let hits = session.recovery.search_filtered(
            &session.messages,
            args["query"].as_str().unwrap_or(""),
            offset + limit + 1,
            |ordinal, message| {
                range.contains(message.recorded_at_ms)
                    && self
                        .context_source_allowed(agent, task, session, ordinal)
            },
        );
        let more = hits.len() > offset + limit;
        let hits = hits
            .into_iter()
            .skip(offset)
            .take(limit)
            .collect::<Vec<_>>();
        let mut output = json!({"hits":hits});
        if args.get("offset").is_some() || more {
            output["next_offset"] = json!(more.then_some(offset + limit));
        }
        if range != crate::context_query::DateRange::default() {
            output["date_basis"] =
                json!("UTC宿主接受时间；旧历史未知时间不匹配");
        }
        Ok(Authorization::Special(output))
    }

    pub(crate) fn context_source_allowed(
        &self,
        agent: &Agent,
        task: &Execution,
        session: &Session,
        ordinal: usize,
    ) -> bool {
        let run = session
            .messages
            .get(ordinal)
            .and_then(|message| message.run)
            .and_then(|id| self.snapshot.runs.get(&id));
        (session.id == agent.session
            || run.is_some_and(|run| {
                run.agent == agent.id || run.task == task.id
            }))
            && crate::collaboration_visibility::collaboration_source_allowed(
                &self.snapshot,
                agent.id,
                session.id,
                ordinal,
                Some(&session.messages),
            )
    }
}

fn context_storage_error(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("冷会话上下文读取失败：{error}"))
}

pub(crate) fn specs() -> Vec<ToolSpec> {
    ["ctx_reduce", "ctx_expand", "ctx_search"]
        .into_iter()
        .map(spec)
        .collect()
}
fn spec(name: &str) -> ToolSpec {
    let properties = if name == "ctx_search" {
        json!({
            "session":{"type":"integer","minimum":1},
            "query":{"type":"string","minLength":1,"maxLength":4096},
            "from":{"type":"string","maxLength":10},
            "to":{"type":"string","maxLength":10},
            "sources":{"type":"array","items":{"type":"string",
                "enum":["memory","note","primer","message","git_commit"]},
                "maxItems":5},
            "offset":{"type":"integer","minimum":0,"maximum":10000},
            "limit":{"type":"integer","minimum":1,"maximum":50}
        })
    } else {
        json!({
            "source":{"type":"object"},
            "session":{"type":"integer","minimum":1},
            "message":{"type":"integer","minimum":1},
            "tag":{"type":"string","minLength":1,"maxLength":80},
            "start":{"type":"integer","minimum":1},
            "end":{"type":"integer","minimum":1},
            "verbose":{"type":"boolean"},
            "drop":{"type":"string","minLength":1,"maxLength":4096},
            "part":{"type":"string","enum":["message","content","call"]},
            "slot":{"type":"integer","minimum":0},
            "offset":{"type":"integer","minimum":0},
            "message_limit":{"type":"integer","minimum":1,"maximum":20},
            "limit":{"type":"integer","minimum":1,"maximum":8192}
        })
    };
    ToolSpec {
        default_policy: None,
        name: name.into(),
        description: match name {
            "ctx_reduce" => concat!(
                "稳定message ID排入pending；drop如1-5,8（不是ordinal）；",
                "全体校验后排队，不立即省token、不删除原文"
            ),
            "ctx_expand" => concat!(
                "按稳定message或tag(ID、ID:content、ID:call:slot)恢复原文；",
                "start/end是两端包含的稳定ID，最多20消息；",
                "verbose=false只读正文；字符分页，不执行原工具"
            ),
            _ => concat!(
                "检索已授权项目事实/原文，去重当前可见内容；",
                "from/to为包含端点UTC YYYY-MM-DD，旧历史未知时间不匹配；",
                "offset/limit分页，返回稳定来源，不触发后台维护"
            ),
        }
        .into(),
        input: json!({
            "type":"object", "properties":properties,
            "required":if name == "ctx_search" { vec!["query"] } else {vec![]},
            "additionalProperties":false
        }),
        output: json!({"type":"object"}),
        generation: 0,
        permission: Permission::Read,
        parallel: false,
    }
}

#[cfg(test)]
#[path = "context_tools_tests.rs"]
mod tests;
