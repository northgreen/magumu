//! 私有性质断言；调用方先完成双层排空，再执行可能 panic 的断言。
use super::*;

/// 私有输入比较器，去掉模型投影附加的来源行。
pub(super) fn original(message: &Message) -> &str {
    match message.content.split_once('\n') {
        Some((head, body))
            if head.starts_with("[source session=") && head.ends_with(']') =>
        {
            body
        }
        _ => &message.content,
    }
}

/// 私有观察失败转业务结果，使持有门时也能统一清理。
pub(super) fn check(ok: bool, message: &str) -> Result<()> {
    if ok {
        return Ok(());
    }
    Err(Error::Protocol(message.into()))
}

/// 原样复制已同步数据库，核对副本代次和全部持久实体。
pub(super) fn crash_image(source: &Path, target: &Path) -> Result<()> {
    let before = Journal::read_latest(source)?;
    let generation = Journal::durable_generation(source)?;
    for suffix in ["", "-wal"] {
        let from = source.with_extension(format!("sqlite{suffix}"));
        if suffix == "-wal" && !from.exists() {
            continue;
        }
        std::fs::copy(from, target.with_extension(format!("sqlite{suffix}")))?;
    }
    check(
        Journal::durable_generation(source)? == generation
            && Journal::durable_generation(target)? == generation,
        "崩溃副本持久代次须保持一致",
    )?;
    check(
        serde_json::to_value(&before)?
            == serde_json::to_value(Journal::read_latest(target)?)?,
        "崩溃副本须保留完整持久事实",
    )
}

/// 私有快照选择器，只接受属于指定 Agent 的唯一 Run。
pub(super) fn run_for(snapshot: &Snapshot, agent: Id) -> Result<&Run> {
    let mut runs = snapshot.runs.values().filter(|r| r.agent == agent);
    let run = runs
        .next()
        .ok_or_else(|| Error::Protocol("首请求尚无 Run".into()))?;
    check(runs.next().is_none(), "插话创建了额外 Run")?;
    Ok(run)
}

/// 私有准备切点完成断言，验证同 Run、原输入和零空助手。
pub(super) fn prepared(snapshot: &Snapshot, seen: &Seen, prefix: &str) {
    let run = run_for(snapshot, seen.agent).unwrap();
    assert_eq!(run.id, seen.run);
    assert_eq!(run.task, seen.turn);
    assert_eq!(run.subject, ExecutionSubject::ConversationTurn(seen.turn));
    assert_eq!(run.state, RunState::Completed);
    assert!(run.error.is_none());
    assert_eq!(run.requests.len(), 2);
    assert_eq!(run.requests[0].failure, Some(Error::RequestInterrupted));
    assert!(run.requests[1].failure.is_none());
    assert_eq!(snapshot.runs.len(), 1);
    assert_eq!(snapshot.turns.len(), 1);
    let turn = &snapshot.turns[&seen.turn];
    assert_eq!(turn.execution.attempts, vec![seen.run]);
    assert_eq!(turn.execution.state, TaskState::Completed);
    let session = snapshot.agents[&seen.agent].session;
    let messages = &snapshot.sessions[&session].messages;
    let dialogue: Vec<_> = messages
        .iter()
        .filter(|m| matches!(m.role.as_str(), "user" | "assistant"))
        .map(|m| (m.role.as_str(), m.content.clone()))
        .collect();
    assert_eq!(
        dialogue,
        vec![
            ("user", format!("{prefix}主线")),
            ("user", format!("{prefix}插话")),
            ("assistant", format!("{prefix}完成")),
        ]
    );
    assert!(messages.iter().filter(|m| m.role == "assistant").all(|m| {
        !m.content.is_empty()
            && m.run == Some(seen.run)
            && m.calls.is_empty()
            && m.replay.is_none()
    }));
    assert_eq!(snapshot.interjections.len(), 1);
    let input = &snapshot.interjections[0];
    assert_eq!(input.id, seen.input);
    assert_eq!(input.run, Some(seen.run));
    assert!(input.delivered);
    assert!(!input.withdrawn);
}

/// 私有切点原文断言，覆盖正文、调用顺序、唯一回执及收到用量。
pub(super) fn payload(snapshot: &Snapshot, seen: &Seen, prefix: &str) {
    let run = run_for(snapshot, seen.agent).unwrap();
    assert_eq!(run.id, seen.run);
    assert_eq!(run.task, seen.turn);
    assert_eq!(run.requests.len(), 1);
    assert_eq!(run.requests[0].failure, Some(Error::RequestInterrupted));
    assert_eq!(run.requests[0].usage, Some(model::usage(prefix)));
    assert_eq!(run.input_tokens, model::usage(prefix).input);
    assert_eq!(run.output_tokens, model::usage(prefix).output);
    let session = snapshot.agents[&seen.agent].session;
    let messages = &snapshot.sessions[&session].messages;
    let assistants: Vec<_> =
        messages.iter().filter(|m| m.role == "assistant").collect();
    assert_eq!(assistants.len(), 1);
    assert_eq!(assistants[0].content, format!("{prefix}部分正文"));
    assert_eq!(assistants[0].run, Some(seen.run));
    let calls = model::calls(prefix);
    assert_eq!(assistants[0].calls, calls);
    assert_eq!(assistants[0].replay, Some(model::replay(prefix)));
    let replies: Vec<_> =
        messages.iter().filter(|m| m.role == "tool").collect();
    assert_eq!(replies.len(), 2);
    assert_eq!(snapshot.tools.len(), 2);
    let expected = serde_json::json!({
        "ok": false, "error": Error::RequestInterrupted,
    });
    for (reply, call) in replies.iter().zip(&calls) {
        assert_eq!(reply.call_id.as_deref(), Some(call.id.as_str()));
        assert_eq!(reply.run, Some(seen.run));
        assert_eq!(
            replies
                .iter()
                .filter(|m| { m.call_id == reply.call_id })
                .count(),
            1
        );
        let value: serde_json::Value =
            serde_json::from_str(original(reply)).unwrap();
        assert_eq!(value, expected);
        assert!(reply.blocks.is_empty());
        assert!(reply.calls.is_empty());
        assert!(reply.replay.is_none());
    }
    for (tool, call) in snapshot.tools.iter().zip(&calls) {
        assert_eq!(tool.id, call.id);
        assert_eq!(tool.name, call.name);
        assert_eq!(tool.arguments, call.arguments);
        assert_eq!(tool.run, seen.run);
        assert_eq!(tool.agent, seen.agent);
        assert_eq!(tool.error, Some(Error::RequestInterrupted));
        assert!(tool.output.is_none());
    }
}

/// 私有恢复断言仅比较原历史事实，允许恢复入口更新运行状态。
pub(super) fn unchanged(before: &Snapshot, after: &Snapshot, seen: &Seen) {
    let session = before.agents[&seen.agent].session;
    assert_eq!(
        before.sessions[&session].messages,
        after.sessions[&session].messages
    );
    assert_eq!(before.tools, after.tools);
    assert_eq!(
        before.runs[&seen.run].requests.len(),
        after.runs[&seen.run].requests.len()
    );
    assert_eq!(
        before.runs[&seen.run].requests[0].usage,
        after.runs[&seen.run].requests[0].usage
    );
    assert_eq!(
        before.runs[&seen.run].requests[0].failure,
        after.runs[&seen.run].requests[0].failure
    );
    let mut expected = before.interjections.clone();
    // 恢复解除尚未投递插话的旧Run归属，其余原始输入和投递事实保持。
    for item in &mut expected {
        if !item.delivered {
            item.run = None;
        }
    }
    assert_eq!(
        serde_json::to_value(&expected).unwrap(),
        serde_json::to_value(&after.interjections).unwrap()
    );
}
