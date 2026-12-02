//! 请求投影补齐中断工具组；原始消息、来源身份和外部副作用保持原样。
use crate::{Error, Id, Message};

/// 为缺少回执的调用生成明确的中断结果，返回派生消息的投影位置。
/// 已有回执逐字保留；调用顺序和同批部分完成的结果保持原样。
pub(super) fn complete(messages: &mut Vec<Message>) -> Vec<usize> {
    let mut pending: Vec<(Option<Id>, String)> = Vec::new();
    let mut inserted = Vec::new();
    let mut output = Vec::with_capacity(messages.len());
    for message in std::mem::take(messages) {
        if message.role != "tool" {
            flush(&mut pending, &mut output, &mut inserted);
        } else if let Some(id) = &message.call_id {
            pending.retain(|(run, call)| *run != message.run || call != id);
        }
        if message.role == "assistant" {
            pending.extend(
                message
                    .calls
                    .iter()
                    .map(|call| (message.run, call.id.clone())),
            );
        }
        output.push(message);
    }
    flush(&mut pending, &mut output, &mut inserted);
    *messages = output;
    inserted
}

fn flush(
    pending: &mut Vec<(Option<Id>, String)>,
    output: &mut Vec<Message>,
    inserted: &mut Vec<usize>,
) {
    for (run, call_id) in pending.drain(..) {
        let mut result = Message::text(
            "tool",
            serde_json::json!({
                "ok": false,
                "error": Error::Interrupted,
            })
            .to_string(),
        );
        result.run = run;
        result.call_id = Some(call_id);
        inserted.push(output.len());
        output.push(result);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ToolCall;
    use proptest::prelude::*;

    #[test]
    fn recovered_orphan_keeps_raw_sources_and_pairs_cached_requests() {
        // 真实事故：工具调用已持久化，中断后追加多条用户消息仍无回执。
        let id = "call_ecb72ee843234c82a35b1b6f82ede8ce";
        let mut call = Message::text("assistant", "");
        call.run = Some(109);
        call.calls.push(ToolCall {
            id: id.into(),
            name: "process.exec".into(),
            arguments: serde_json::json!({
                "program": "git", "args": ["status", "--short"],
            }),
        });
        call.replay = Some(crate::ModelReplay {
            domain: "incident-domain".into(),
            items: vec![serde_json::json!({
                "type": "function_call", "call_id": id,
                "name": "t_70726f636573732e65786563",
                "arguments": call.calls[0].arguments.to_string(),
            })],
            summary: vec![],
        });
        let mut session = crate::Session {
            id: 26,
            messages: vec![call, Message::text("user", "继续")],
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
            recovery: crate::RecoveryState::default(),
        };
        crate::context::synchronize(&mut session).unwrap();
        let mut snapshot = crate::Snapshot::default();
        snapshot.sessions.insert(session.id, session);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.jsonl");
        let (mut journal, _) = crate::Journal::open(&path).unwrap();
        journal.append(&snapshot).unwrap();
        drop(journal);

        let (_journal, restored) = crate::Journal::open(&path).unwrap();
        let mut session = restored.sessions[&26].clone();
        let raw = serde_json::to_value(&session.messages).unwrap();
        let sources = serde_json::to_value(&session.recovery.sources).unwrap();
        let builder = crate::ContextBuilder {
            limit: 32768,
            output_reserve: 4096,
            margin: 512,
        };
        let model = crate::DemoModel;
        let (plain, _) = builder
            .build(&session, "system", "runtime", &[], &model)
            .unwrap();
        assert_pair(&plain, id);
        let first = builder
            .materialize(&session, "system", "runtime", &[], &model, "demo")
            .unwrap();
        assert_pair(&first.messages, id);
        session.recovery.materialized = Some(first.materialization);
        let cached = builder
            .materialize(&session, "system", "runtime", &[], &model, "demo")
            .unwrap();
        assert_pair(&cached.messages, id);
        assert_eq!(serde_json::to_value(&session.messages).unwrap(), raw);
        assert_eq!(
            serde_json::to_value(&session.recovery.sources).unwrap(),
            sources,
        );
    }

    fn assert_pair(messages: &[Message], id: &str) {
        let index = messages
            .iter()
            .position(|m| m.calls.iter().any(|call| call.id == id))
            .unwrap();
        assert!(messages[index].replay.is_some());
        let result = &messages[index + 1];
        assert_eq!(result.role, "tool");
        assert_eq!(result.call_id.as_deref(), Some(id));
        assert_eq!(result.run, Some(109));
        let value: serde_json::Value =
            serde_json::from_str(&result.content).unwrap();
        assert_eq!(value["error"]["kind"], "Interrupted");
    }

    proptest! {
        #[test]
        fn partial_tool_groups_keep_results_and_repair_idempotently(
            ids in prop::collection::btree_set("[a-z]{1,12}", 1..8),
            completed in 0usize..8,
        ) {
            let mut call = Message::text("assistant", "");
            call.run = Some(7);
            call.calls = ids.iter().map(|id| ToolCall {
                id: id.clone(),
                name: "process.exec".into(),
                arguments: serde_json::json!({}),
            }).collect();
            let mut messages = vec![call];
            for id in ids.iter().take(completed) {
                let mut result = Message::text("tool", "original result");
                result.run = Some(7);
                result.call_id = Some(id.clone());
                messages.push(result);
            }
            let originals = messages.clone();
            messages.push(Message::text("user", "继续"));
            let inserted = complete(&mut messages);
            prop_assert_eq!(inserted.len(), ids.len().saturating_sub(completed));
            for (actual, original) in messages.iter().zip(&originals) {
                prop_assert_eq!(
                    serde_json::to_value(actual).unwrap(),
                    serde_json::to_value(original).unwrap(),
                );
            }
            prop_assert_eq!(messages.last().unwrap().role.as_str(), "user");
            let results: Vec<_> = messages.iter()
                .filter(|m| m.role == "tool").collect();
            prop_assert_eq!(results.len(), ids.len());
            for index in inserted {
                let value: serde_json::Value =
                    serde_json::from_str(&messages[index].content).unwrap();
                prop_assert_eq!(value["error"]["kind"].as_str(), Some("Interrupted"));
            }
            let repaired = serde_json::to_value(&messages).unwrap();
            prop_assert!(complete(&mut messages).is_empty());
            prop_assert_eq!(serde_json::to_value(&messages).unwrap(), repaired);
        }
    }
}
