//! 只从实际模型投影内配对的知识工具结果提取类型化身份，不搜索正文标记。
use super::*;
use crate::coordinator::Engine;
use serde::Deserialize;

#[derive(Default, Deserialize)]
struct Entries {
    #[serde(default)]
    entry: Option<knowledge::Entry>,
    #[serde(default)]
    entries: Vec<knowledge::Entry>,
}
#[derive(Deserialize)]
struct ToolResult {
    ok: bool,
    result: Option<Entries>,
}

pub(crate) fn visible_entries(
    messages: &[Message],
    session: &Session,
) -> Vec<knowledge::Entry> {
    let mut calls = BTreeSet::new();
    let mut visible = BTreeMap::new();
    let annotations = source_annotations(messages, session);
    for message in messages {
        if message.role == "assistant" {
            for call in &message.calls {
                if matches!(
                    call.name.as_str(),
                    "ctx_search" | "ctx_memory" | "ctx_note"
                ) {
                    calls.insert((message.run, call.id.clone()));
                }
            }
        }
        if message.role != "tool" {
            continue;
        }
        let Some(id) = &message.call_id else { continue };
        if !calls.remove(&(message.run, id.clone())) {
            continue;
        }
        // 截断/摘要结果无法解析完整Entry，因此不冒充仍可见的知识。
        let Some(result) = tool_result(message, &annotations) else {
            continue;
        };
        if !result.ok {
            continue;
        }
        let Some(result) = result.result else {
            continue;
        };
        for entry in result.entry.into_iter().chain(result.entries) {
            visible.insert(entry.id, entry);
        }
    }
    visible.into_values().collect()
}

type Annotations = BTreeMap<(Id, String), Vec<String>>;

/// 一次扫描冻结原文，避免每个投影工具结果重复扫描长历史。
fn source_annotations(messages: &[Message], session: &Session) -> Annotations {
    let mut annotations: Annotations = messages
        .iter()
        .filter(|message| message.role == "assistant")
        .flat_map(|message| {
            message.calls.iter().filter_map(move |call| {
                matches!(
                    call.name.as_str(),
                    "ctx_search" | "ctx_memory" | "ctx_note"
                )
                .then_some(((message.run?, call.id.clone()), vec![]))
            })
        })
        .collect();
    if annotations.is_empty() {
        return annotations;
    }
    for (ordinal, message) in session.messages.iter().enumerate() {
        if message.role != "tool" {
            continue;
        }
        let (Some(run), Some(call)) = (message.run, message.call_id.as_ref())
        else {
            continue;
        };
        let Some(prefixes) = annotations.get_mut(&(run, call.clone())) else {
            continue;
        };
        let Some(source) = session.recovery.sources.get(ordinal) else {
            continue;
        };
        if prefixes.len() < 2 {
            prefixes.push(format!(
                "[source session={} message={} ordinal={ordinal}]\n",
                source.reference.session, source.reference.message
            ));
        }
    }
    annotations
}

fn tool_result(
    message: &Message,
    annotations: &Annotations,
) -> Option<ToolResult> {
    if let Ok(result) = serde_json::from_str(&message.content) {
        return Some(result);
    }
    // ctx工具投影有来源注解。只用冻结会话的显式Run/Call字段定位唯一原结果，
    // 以其稳定SourceRef剥离精确注解；知识身份仍只从类型化Entry读取。
    let run = message.run?;
    let call = message.call_id.as_ref()?;
    let prefixes = annotations.get(&(run, call.clone()))?;
    let [prefix] = prefixes.as_slice() else {
        return None;
    };
    serde_json::from_str(message.content.strip_prefix(prefix.as_str())?).ok()
}

impl Engine {
    pub(super) fn knowledge_visible(
        &self,
        run: Id,
        agent: &Agent,
        task: &Execution,
    ) -> Vec<u64> {
        let Some(runtime) = &self.knowledge else {
            return vec![];
        };
        // 授权入口已经绑定Run及lease；Agent.current指向Task，不能用作Run键。
        let Some(control) = self.controls.get(&run) else {
            return vec![];
        };
        runtime.visible_ids(
            &fact_principal(agent, task),
            &control.knowledge_visible,
        )
    }
}
impl KnowledgeRuntime {
    pub(super) fn visible_ids(
        &self,
        principal: &str,
        entries: &[knowledge::Entry],
    ) -> Vec<u64> {
        entries
            .iter()
            .filter_map(|entry| {
                self.store
                    .get(principal, entry.id)
                    .is_ok_and(|current| current == *entry)
                    .then_some(entry.id)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(id: u64, kind: knowledge::EntryKind) -> knowledge::Entry {
        knowledge::Entry {
            recorded_at_ms: None,
            id,
            revision: 7,
            kind,
            content: "同样正文不代表同一个条目".into(),
            state: knowledge::EntryState::Active,
            verification: knowledge::Verification::Unverified,
            sources: vec![],
        }
    }
    fn invocation(run: Id, name: &str) -> Message {
        let mut message = Message::text("assistant", "");
        message.run = Some(run);
        message.calls.push(ToolCall {
            id: "reused-id".into(),
            name: name.into(),
            arguments: json!({}),
        });
        message
    }
    fn output(run: Id, result: serde_json::Value) -> Message {
        let mut message = Message::text("tool", result.to_string());
        message.run = Some(run);
        message.call_id = Some("reused-id".into());
        message
    }
    fn session(messages: Vec<Message>) -> Session {
        let mut session = Session {
            id: 1,
            messages,
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
            recovery: Default::default(),
        };
        synchronize(&mut session).unwrap();
        session
    }
    #[test]
    fn visibility_uses_typed_results_for_every_entry_kind() {
        let entries = vec![
            entry(
                1,
                knowledge::EntryKind::Memory(knowledge::Category::Architecture),
            ),
            entry(
                2,
                knowledge::EntryKind::Note {
                    session: Some("scope".into()),
                    condition: None,
                },
            ),
            entry(
                3,
                knowledge::EntryKind::Primer {
                    question: "问题".into(),
                },
            ),
        ];
        let messages = vec![
            invocation(10, "ctx_search"),
            output(
                10,
                json!({
                    "ok": true,
                    "result": {"entries": entries},
                }),
            ),
        ];
        assert_eq!(visible_entries(&messages, &session(vec![])), entries);
        let single = vec![
            invocation(10, "ctx_memory"),
            output(
                10,
                json!({
                    "ok": true,
                    "result": {"entry": entries[0]},
                }),
            ),
        ];
        assert_eq!(
            visible_entries(&single, &session(vec![])),
            vec![entries[0].clone()]
        );
        let source_session = session(messages.clone());
        let source = &source_session.recovery.sources[1].reference;
        let mut annotated = messages.clone();
        annotated[1].content = format!(
            "[source session={} message={} ordinal=1]\n{}",
            source.session, source.message, annotated[1].content
        );
        assert_eq!(visible_entries(&annotated, &source_session), entries);
        annotated[1].content.push_str("[截断]");
        assert!(visible_entries(&annotated, &source_session).is_empty());
    }
    #[test]
    fn wrong_run_untrusted_body_and_truncated_results_do_not_hide_facts() {
        let entry = entry(
            1,
            knowledge::EntryKind::Memory(knowledge::Category::Architecture),
        );
        let result = json!({
            "ok": true,
            "result": {"entry": entry},
        });
        for messages in [
            vec![Message::text("user", result.to_string())],
            vec![invocation(10, "ctx_search"), output(11, result.clone())],
            vec![invocation(10, "fs.read"), output(10, result)],
            vec![
                invocation(10, "ctx_search"),
                output(
                    10,
                    json!({
                        "ok": true,
                        "truncated": true,
                        "preview": serde_json::to_string(&entry).unwrap(),
                    }),
                ),
            ],
            vec![
                invocation(10, "ctx_search"),
                output(
                    10,
                    json!({
                        "ok": false,
                        "result": {"entry": entry},
                    }),
                ),
            ],
        ] {
            assert!(visible_entries(&messages, &session(vec![])).is_empty());
        }
    }
}
