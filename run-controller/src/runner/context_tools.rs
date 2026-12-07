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
        if let Some(runtime) = &self.knowledge {
            runtime.ingest(&self.snapshot)?;
            if name == "ctx_search" {
                return self.knowledge_search(run, agent, task, args);
            }
            if name == "ctx_expand" && args.get("source").is_some() {
                return self.knowledge_expand(agent, task, args);
            }
        }
        let session_id = args["session"].as_u64().unwrap_or(agent.session);
        let session = self
            .snapshot
            .sessions
            .get(&session_id)
            .ok_or_else(|| Error::Unknown("context session".into()))?;
        if name == "ctx_search" {
            return self.local_context_search(agent, task, session, &args);
        }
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
        let selection = Selection::parse(session, &args)?;
        // 全范围先授权和检查墓碑；字符页未覆盖的后续来源也不能绕过。
        for source in &selection.sources {
            let ordinal = session
                .recovery
                .locate(source, &session.messages)
                .map_err(recovery_error)?;
            if !self.context_source_allowed(agent, task, session_id, ordinal) {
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
        let session = self.snapshot.sessions.get_mut(&session_id).unwrap();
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
                    page_number(&args, "offset", 0)?,
                    page_number(&args, "limit", 4096)?,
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
        session.recovery = recovery;
        session.context_revision += 1;
        self.publish(EventKind::Changed);
        Ok(Authorization::Special(output))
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
                    && self.context_source_allowed(
                        agent, task, session.id, ordinal,
                    )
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
        session: Id,
        ordinal: usize,
    ) -> bool {
        if !self.collaboration_source_allowed(agent.id, session, ordinal) {
            return false;
        }
        if session == agent.session {
            return true;
        }
        self.snapshot
            .sessions
            .get(&session)
            .and_then(|session| session.messages.get(ordinal))
            .and_then(|message| message.run)
            .and_then(|run| self.snapshot.runs.get(&run))
            .is_some_and(|run| run.task == task.id || run.agent == agent.id)
    }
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
