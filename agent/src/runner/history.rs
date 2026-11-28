//! 历史读取只恢复原文，来源授权和墓碑检查在每页执行；call_id只定位审计记录。
use super::Authorization;
use crate::coordinator::Engine;
use crate::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(super) const DESCRIPTION: &str = "恢复历史原文，元数据与正文分离。run是执行尝试ID；call是该run内工具审计ID，绝非稳定消息ID。传call时part默认output，可选arguments/error；无call时part默认content，message_start为0-based原文序号、message_limit最多20；也可message传稳定消息ID。offset/limit单位为Unicode标量，默认0/4096、最多8192。返回metadata、原文text、complete、next_offset、version；续页回传version可检测SourceChanged。例：{\"run\":19,\"call\":\"read_1\",\"part\":\"output\",\"limit\":1024}；无call例：{\"run\":19,\"message_start\":0,\"message_limit\":1}。原工具组配对身份保留于metadata；每页复核逐消息权限和墓碑，审计记录永远不会按call_id猜测原始SourceRef。";

pub(super) fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "run": {"type": "integer", "minimum": 1,
                "description": "执行尝试Run ID；用于定位历史所属会话"},
            "call": {"type": "string", "minLength": 1,
                "description": "该Run的工具审计ID；非稳定SourceRef"},
            "message": {"type": "integer", "minimum": 1,
                "description": "稳定消息ID；与message_start/call互斥"},
            "part": {"type": "string", "enum": ["output", "arguments", "error", "content"],
                "description": "工具默认output，消息默认content；元数据始终独立返回"},
            "message_start": {"type": "integer", "minimum": 0,
                "description": "原文数组0-based序号，非稳定消息ID"},
            "message_limit": {"type": "integer", "minimum": 1, "maximum": 20,
                "description": "选择消息数，默认1；工具组配对范围自动扩展"},
            "offset": {"type": "integer", "minimum": 0,
                "description": "所选正文Unicode标量偏移，默认0"},
            "limit": {"type": "integer", "minimum": 1, "maximum": 8192,
                "description": "正文页Unicode标量上限，默认4096"},
            "version": {"type": "string",
                "description": "续页原样回传，来源变化明确报SourceChanged"}
        },
        "required": ["run"], "additionalProperties": false
    })
}

impl Engine {
    pub(super) fn history(
        &mut self,
        agent: &Agent,
        task: &Task,
        args: Value,
    ) -> Result<Authorization> {
        let run = args["run"].as_u64().unwrap_or(0);
        let source = self
            .snapshot
            .runs
            .get(&run)
            .ok_or_else(|| Error::Unknown("history run".into()))?;
        if source.agent != agent.id && source.task != task.id {
            return Err(Error::PermissionDenied("history run".into()));
        }
        let source_task = source.task;
        let session_id = self.snapshot.agents[&source.agent].session;
        // 同轮追加的工具消息尚未经过下一次Prepare，也必须先登记稳定身份。
        // synchronize保留已有来源和墓碑，原文变更仍显式拒绝。
        synchronize(self.snapshot.sessions.get_mut(&session_id).unwrap())
            .map_err(history_recovery_error)?;
        let session = &self.snapshot.sessions[&session_id];
        if let Some(call) = args["call"].as_str() {
            if args.get("message").is_some()
                || args.get("message_start").is_some()
                || args.get("message_limit").is_some()
            {
                return Err(Error::InvalidArguments("call与消息选择器互斥".into()));
            }
            // ToolExecution没有稳定source字段，保守复核整个Run的来源，绝不反查同名call。
            for (ordinal, message) in session.messages.iter().enumerate() {
                if message.run == Some(run) {
                    self.history_source(agent, task, session, ordinal)?;
                }
            }
            let execution = self
                .snapshot
                .tools
                .iter()
                .find(|entry| entry.run == run && entry.id == call)
                .ok_or_else(|| Error::Unknown("history artifact".into()))?;
            let part = args["part"].as_str().unwrap_or("output");
            let text = match part {
                "output" => raw_value(execution.output.as_ref())?,
                "arguments" => raw_value(Some(&execution.arguments))?,
                "error" => execution
                    .error
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?
                    .unwrap_or_default(),
                _ => {
                    return Err(Error::InvalidArguments(
                        "call的part须为output/arguments/error".into(),
                    ));
                }
            };
            let metadata = json!({
                "kind": "tool_execution", "run": run, "task": source_task,
                "agent": execution.agent, "call": execution.id, "name": execution.name,
                "tool_session": execution.tool_session,
                "tool_generation": execution.tool_generation,
                "state": execution.state, "error_kind": execution.error.as_ref().map(Error::kind),
                "started_ms": execution.started_ms, "finished_ms": execution.finished_ms,
                "source": null, "source_basis": "audit_record; no inferred SourceRef"
            });
            return paginate(metadata, vec![], part, &text, &args);
        }
        if args["part"].as_str().is_some_and(|part| part != "content") {
            return Err(Error::InvalidArguments("消息读取的part须为content".into()));
        }
        let (start, end) = selection(session, &args)?;
        let mut metadata = Vec::new();
        let mut parts = Vec::new();
        let mut text = String::new();
        for ordinal in start..end {
            self.history_source(agent, task, session, ordinal)?;
            let message = &session.messages[ordinal];
            let entry = session
                .recovery
                .sources
                .iter()
                .find(|entry| entry.ordinal == ordinal)
                .ok_or_else(|| Error::Unknown("history source".into()))?;
            let offset = text.chars().count();
            text.push_str(&message.content);
            parts.push(json!({"source": entry.reference,
                "offset": offset, "total_chars": message.content.chars().count()}));
            metadata.push(json!({"source": entry.reference, "ordinal": ordinal,
                "role": message.role, "run": message.run, "call_id": message.call_id,
                "calls": message.calls.iter().enumerate().map(|(slot, call)| {
                    json!({"owner": entry.reference.message, "slot": slot,
                        "id": call.id, "name": call.name})
                }).collect::<Vec<_>>(),
                "recorded_at_ms": message.recorded_at_ms, "finish": message.finish,
                "block_count": message.blocks.len()}));
        }
        paginate(
            json!({"kind": "messages", "session": session.id,
            "message_start": start, "message_end": end,
            "messages": metadata}),
            parts,
            "content",
            &text,
            &args,
        )
    }

    fn history_source(
        &self,
        agent: &Agent,
        task: &Task,
        session: &Session,
        ordinal: usize,
    ) -> Result<()> {
        if !self.context_source_allowed(agent, task, session.id, ordinal) {
            return Err(Error::PermissionDenied("history message source".into()));
        }
        let source = session
            .recovery
            .sources
            .iter()
            .find(|entry| entry.ordinal == ordinal)
            .ok_or_else(|| Error::Unknown("history source".into()))?;
        session
            .recovery
            .locate(&source.reference, &session.messages)
            .map_err(history_recovery_error)?;
        if let Some(runtime) = &self.knowledge
            && runtime
                .store
                .source_deleted(&runtime.source(&source.reference)?)
                .map_err(Error::Knowledge)?
        {
            return Err(Error::Knowledge(magumu_knowledge::Error::DeletedSource));
        }
        Ok(())
    }
}
fn history_recovery_error(error: RecoveryError) -> Error {
    match error {
        RecoveryError::SourceChanged => Error::SourceChanged {
            expected: "recorded source".into(),
            actual: "changed source".into(),
        },
        other => super::context_selection::recovery_error(other),
    }
}

fn raw_value(value: Option<&Value>) -> Result<String> {
    match value {
        None => Ok(String::new()),
        Some(Value::String(text)) => Ok(text.clone()),
        Some(value) => Ok(serde_json::to_string(value)?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(text: &str, args: Value) -> Value {
        let result = paginate(
            json!({"run": 19, "call": "read"}),
            vec![],
            "output",
            text,
            &args,
        )
        .unwrap();
        let Authorization::Special(value) = result else {
            panic!("history must produce structured data");
        };
        value
    }

    #[test]
    fn raw_output_json_is_encoded_once_and_version_checked() {
        let text = "中文😀\r\n\"quoted\"";
        assert_eq!(raw_value(Some(&json!(text))).unwrap(), text);
        let object = json!({"text": text, "complete": false});
        let raw = raw_value(Some(&object)).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&raw).unwrap(), object);
        let first = page(&raw, json!({"limit": 4}));
        let second = page(
            &raw,
            json!({
                "offset": 4, "version": first["version"]
            }),
        );
        assert_eq!(
            format!(
                "{}{}",
                first["text"].as_str().unwrap(),
                second["text"].as_str().unwrap()
            ),
            raw
        );
        assert!(matches!(
            paginate(
                json!({"run": 19, "call": "read"}),
                vec![],
                "output",
                "changed",
                &json!({"version": first["version"]})
            ),
            Err(Error::SourceChanged { .. })
        ));
    }

    #[test]
    fn error_body_preserves_type_and_fields() {
        let error = Error::SourceChanged {
            expected: "before".into(),
            actual: "after".into(),
        };
        let raw = serde_json::to_string(&error).unwrap();
        let result = page(&raw, json!({"limit": 8192}));
        let restored: Error = serde_json::from_str(result["text"].as_str().unwrap()).unwrap();
        assert_eq!(restored, error);
    }
}
fn selection(session: &Session, args: &Value) -> Result<(usize, usize)> {
    let start = if let Some(id) = args["message"].as_u64() {
        if args.get("message_start").is_some() {
            return Err(Error::InvalidArguments("message与message_start互斥".into()));
        }
        session
            .recovery
            .sources
            .iter()
            .find(|entry| entry.reference.message == id)
            .map(|entry| entry.ordinal)
            .ok_or_else(|| Error::Unknown("history message".into()))?
    } else {
        super::context_selection::page_number(args, "message_start", 0)?
    };
    if start >= session.messages.len() {
        return Err(Error::InvalidArguments("message_start超出历史".into()));
    }
    let count = super::context_selection::page_number(args, "message_limit", 1)?;
    let mut begin = start;
    let mut end = (start + count).min(session.messages.len());
    // 依稳定owner扩展整批调用弧；provider_id仅留给模型协议配对。
    loop {
        let previous = (begin, end);
        let mut owners = std::collections::BTreeSet::new();
        for entry in &session.recovery.sources {
            if (begin..end).contains(&entry.ordinal) {
                if let Some(call) = &entry.reference.call {
                    owners.insert(call.owner);
                }
                if !session.messages[entry.ordinal].calls.is_empty() {
                    owners.insert(entry.reference.message);
                }
            }
        }
        for entry in &session.recovery.sources {
            if owners.contains(&entry.reference.message)
                || entry
                    .reference
                    .call
                    .as_ref()
                    .is_some_and(|call| owners.contains(&call.owner))
            {
                begin = begin.min(entry.ordinal);
                end = end.max(entry.ordinal + 1);
            }
        }
        if previous == (begin, end) {
            return Ok((begin, end));
        }
    }
}
fn paginate(
    metadata: Value,
    parts: Vec<Value>,
    part: &str,
    text: &str,
    args: &Value,
) -> Result<Authorization> {
    let mut hasher = Sha256::new();
    hasher.update(serde_json::to_vec(&metadata)?);
    hasher.update(part.as_bytes());
    hasher.update(text.as_bytes());
    let version = format!("{:x}", hasher.finalize());
    if let Some(expected) = args["version"].as_str()
        && expected != version
    {
        return Err(Error::SourceChanged {
            expected: expected.into(),
            actual: version,
        });
    }
    let offset = super::context_selection::page_number(args, "offset", 0)?;
    let limit = super::context_selection::page_number(args, "limit", 4096)?;
    let total = text.chars().count();
    if offset > total {
        return Err(Error::InvalidArguments("offset超出正文".into()));
    }
    let page: String = text.chars().skip(offset).take(limit).collect();
    let next = offset + page.chars().count();
    Ok(Authorization::Special(
        json!({"metadata": metadata, "parts": parts,
        "part": part, "version": version, "text": page, "offset": offset,
        "total_chars": total, "complete": next == total,
        "next_offset": (next < total).then_some(next)}),
    ))
}
