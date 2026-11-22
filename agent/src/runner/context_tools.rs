//! 模型工具边缘允许JSON；原始来源、投影和组件之间保持类型化协议。
use super::Authorization;
use crate::coordinator::Engine;
use crate::*;
use serde_json::{Value, json};

impl Engine {
    pub(super) fn context_tool(
        &mut self,
        agent: &Agent,
        task: &Task,
        name: &str,
        args: Value,
    ) -> Result<Authorization> {
        let session_id = args["session"].as_u64().unwrap_or(agent.session);
        let session = self
            .snapshot
            .sessions
            .get(&session_id)
            .ok_or_else(|| Error::Unknown("context session".into()))?;
        if name == "ctx_search" {
            // 本地扫描先复用稳定来源；项目FTS由独立知识组件提供，不跨域猜权限。
            let hits = session
                .recovery
                .search(
                    &session.messages,
                    args["query"].as_str().unwrap_or(""),
                    args["limit"].as_u64().unwrap_or(10) as usize,
                )
                .into_iter()
                .filter(|hit| self.context_source_allowed(agent, task, session_id, hit.ordinal))
                .collect::<Vec<_>>();
            return Ok(Authorization::Special(json!({"hits": hits})));
        }
        let message = args["message"]
            .as_u64()
            .ok_or_else(|| Error::InvalidArguments("message stable ID".into()))?;
        let entry = session
            .recovery
            .sources
            .iter()
            .find(|entry| entry.reference.message == message)
            .ok_or_else(|| Error::Unknown("context source".into()))?;
        if !self.context_source_allowed(agent, task, session_id, entry.ordinal) {
            return Err(Error::PermissionDenied("context source".into()));
        }
        let count = args["message_limit"].as_u64().unwrap_or(1) as usize;
        if name == "ctx_expand"
            && (entry.ordinal
                ..entry
                    .ordinal
                    .saturating_add(count)
                    .min(session.messages.len()))
                .any(|ordinal| !self.context_source_allowed(agent, task, session_id, ordinal))
        {
            return Err(Error::PermissionDenied("context range".into()));
        }
        let mut source = entry.reference.clone();
        source.part = match args["part"].as_str().unwrap_or("message") {
            "content" => SourcePart::Content,
            "message" => SourcePart::Message,
            "call" => SourcePart::Call {
                slot: args["slot"].as_u64().unwrap_or(0) as usize,
            },
            _ => return Err(Error::InvalidArguments("part".into())),
        };
        if name == "ctx_reduce" && session_id != agent.session {
            return Err(Error::PermissionDenied(
                "cannot stamp another session".into(),
            ));
        }
        let session = self.snapshot.sessions.get_mut(&session_id).unwrap();
        let output = match name {
            "ctx_reduce" => {
                let operation =
                    session
                        .recovery
                        .reduce(&session.messages, source, session.context_revision);
                json!({"operation": operation, "stats": session.recovery.stats})
            }
            "ctx_expand" => {
                let result = session.recovery.expand_range(
                    &session.messages,
                    &source,
                    count,
                    args["offset"].as_u64().unwrap_or(0) as usize,
                    args["limit"].as_u64().unwrap_or(4096) as usize,
                );
                if let Ok(range) = &result {
                    for page in &range.pages {
                        session
                            .recovery
                            .restore(&page.source, &session.messages)
                            .map_err(|error| Error::Protocol(format!("{error:?}")))?;
                    }
                }
                json!({"page": result})
            }
            _ => return Err(Error::Unknown("context tool".into())),
        };
        session.context_revision += 1;
        self.publish(EventKind::Changed);
        Ok(Authorization::Special(output))
    }

    fn context_source_allowed(
        &self,
        agent: &Agent,
        task: &Task,
        session: Id,
        ordinal: usize,
    ) -> bool {
        if session == agent.session {
            return true;
        }
        self.snapshot
            .sessions
            .get(&session)
            .and_then(|session| session.messages.get(ordinal))
            .and_then(|message| message.run)
            .and_then(|run| self.snapshot.runs.get(&run))
            .is_some_and(|run| run.task == task.id)
    }
}

pub(super) fn specs() -> Vec<ToolSpec> {
    ["ctx_reduce", "ctx_expand", "ctx_search"]
        .into_iter()
        .map(spec)
        .collect()
}

fn spec(name: &str) -> ToolSpec {
    let properties = if name == "ctx_search" {
        json!({
            "session": {"type": "integer", "minimum": 1},
            "query": {"type": "string", "minLength": 1, "maxLength": 4096},
            "limit": {"type": "integer", "minimum": 1, "maximum": 50}
        })
    } else {
        json!({
            "session": {"type": "integer", "minimum": 1},
            "message": {"type": "integer", "minimum": 1},
            "part": {"type": "string", "enum": ["message", "content", "call"]},
            "slot": {"type": "integer", "minimum": 0},
            "offset": {"type": "integer", "minimum": 0},
            "message_limit": {"type": "integer", "minimum": 1, "maximum": 20},
            "limit": {"type": "integer", "minimum": 1, "maximum": 8192}
        })
    };
    ToolSpec {
        name: name.into(),
        description: if name == "ctx_reduce" {
            "将稳定来源排入pending回收队列；不立即省token，不删除原文"
        } else if name == "ctx_expand" {
            "按稳定message身份分页恢复原文或call slot，不执行原工具"
        } else {
            "检索当前Session已退出投影的本地原文，返回稳定来源"
        }
        .into(),
        input: json!({
            "type": "object", "properties": properties,
            "required": if name == "ctx_search" { vec!["query"] } else { vec!["message"] },
            "additionalProperties": false
        }),
        output: json!({"type": "object"}),
        generation: 0,
        permission: Permission::Read,
        parallel: false,
    }
}
