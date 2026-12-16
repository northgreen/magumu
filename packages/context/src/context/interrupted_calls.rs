//! 请求投影补齐中断工具组；原始消息、来源身份和外部副作用保持原样。
use crate::{Id, Message, RecoveryError, RecoveryResult};
use magumu_session_api::Error;

/// 为缺少回执的调用生成明确的中断结果，返回派生消息的投影位置。
/// 已有回执逐字保留；调用顺序和同批部分完成的结果保持原样。
pub(super) fn complete(messages: &mut Vec<Message>) -> Vec<usize> {
    let mut pending = PendingCalls::default();
    let mut inserted = Vec::new();
    let mut output = Vec::with_capacity(messages.len());
    for message in std::mem::take(messages) {
        pending.before(&message, |receipt| {
            inserted.push(output.len());
            output.push(receipt);
        });
        output.push(message);
    }
    pending.finish(|receipt| {
        inserted.push(output.len());
        output.push(receipt);
    });
    *messages = output;
    inserted
}

/// 后续非工具消息确认前一工具组已经中断。
pub(super) fn interrupts(message: &Message) -> bool {
    message.role != "tool"
}

/// 调用身份同时包含 Run 与 call_id，供分组和派生回执共用。
#[derive(Default)]
pub(super) struct PendingCalls(Vec<(Option<Id>, String)>);

impl PendingCalls {
    pub(super) fn before(
        &mut self,
        message: &Message,
        mut emit: impl FnMut(Message),
    ) {
        for (run, call_id) in self.observe(message) {
            emit_receipt(run, call_id, &mut emit);
        }
    }

    pub(super) fn observe(
        &mut self,
        message: &Message,
    ) -> Vec<(Option<Id>, String)> {
        let interrupted = if interrupts(message) {
            std::mem::take(&mut self.0)
        } else {
            self.resolve(message);
            Vec::new()
        };
        if message.role == "assistant" {
            self.record(message);
        }
        interrupted
    }

    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    pub(super) fn finish(&mut self, mut emit: impl FnMut(Message)) {
        for (run, call_id) in self.0.drain(..) {
            emit_receipt(run, call_id, &mut emit);
        }
    }

    fn record(&mut self, message: &Message) -> bool {
        let mut unique = true;
        for call in &message.calls {
            let key = (message.run, call.id.clone());
            unique &= !self.0.contains(&key);
            self.0.push(key);
        }
        unique
    }

    fn resolve(&mut self, message: &Message) -> bool {
        let Some(id) = &message.call_id else {
            return true;
        };
        let before = self.0.len();
        self.0
            .retain(|(run, call)| *run != message.run || call != id);
        self.0.len() < before
    }
}

/// 原文闭合组的坐标；末尾仍有待执行调用时保留在组外。
/// 扫描完整历史可用后续消息确认中断，所有坐标始终指向原文。
pub(super) fn closed_groups(
    messages: &[Message],
) -> RecoveryResult<Vec<std::ops::Range<usize>>> {
    let mut groups = Vec::new();
    visit_closed_groups(messages, |range, _| {
        groups.push(range);
        Ok(())
    })?;
    Ok(groups)
}

/// Visit closed groups without retaining coordinates for archived history.
pub(super) fn visit_closed_groups(
    messages: &[Message],
    mut visit: impl FnMut(std::ops::Range<usize>, bool) -> RecoveryResult<()>,
) -> RecoveryResult<()> {
    let mut pending = PendingCalls::default();
    let mut start = 0;
    for (ordinal, message) in messages.iter().enumerate() {
        if interrupts(message) && !pending.0.is_empty() {
            visit(start..ordinal, true)?;
            start = ordinal;
            pending.0.clear();
        }
        if !pending.record(message) || !pending.resolve(message) {
            return Err(RecoveryError::InvalidSummary);
        }
        if pending.0.is_empty() {
            visit(start..ordinal + 1, false)?;
            start = ordinal + 1;
        }
    }
    Ok(())
}

/// 单次读取必须给出恰好一个闭合组；历史中断由同一冻结视图确认。
pub(super) fn validate_group(messages: &[Message], interrupted: bool) -> bool {
    if messages.is_empty() {
        return false;
    }
    let mut pending = PendingCalls::default();
    for (offset, message) in messages.iter().enumerate() {
        if offset > 0 && (pending.0.is_empty() || interrupts(message)) {
            return false;
        }
        if !pending.record(message) || !pending.resolve(message) {
            return false;
        }
    }
    pending.0.is_empty() != interrupted
}

pub(super) fn interrupted_content() -> String {
    serde_json::json!({"ok": false, "error": Error::Interrupted}).to_string()
}

fn emit_receipt(
    run: Option<Id>,
    call_id: String,
    mut emit: impl FnMut(Message),
) {
    let mut result = Message::text("tool", interrupted_content());
    result.run = run;
    result.call_id = Some(call_id);
    emit(result);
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
        call.replay = Some(magumu_session_api::ModelReplay {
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
        let mut session: crate::Session =
            serde_json::from_slice(&serde_json::to_vec(&session).unwrap())
                .unwrap();
        let raw = serde_json::to_value(&session.messages).unwrap();
        let sources = serde_json::to_value(&session.recovery.sources).unwrap();
        let builder = crate::context::AlgorithmBuilder {
            limit: 32768,
            output_reserve: 4096,
            margin: 512,
        };
        let model = crate::test_support::CountingModel;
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
            prop_assert_eq!(
                inserted.len(), ids.len().saturating_sub(completed),
            );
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
                prop_assert_eq!(
                    value["error"]["kind"].as_str(), Some("Interrupted"),
                );
            }
            let repaired = serde_json::to_value(&messages).unwrap();
            prop_assert!(complete(&mut messages).is_empty());
            prop_assert_eq!(serde_json::to_value(&messages).unwrap(), repaired);
        }
    }
}
