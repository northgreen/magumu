//! 单写者重建的保护生命周期与硬预算边界。
use super::*;
use std::collections::BTreeMap;

fn policy(count: usize) -> ProjectionProtection {
    ProjectionProtection {
        recent_tokens: 1,
        tool_retention: BTreeMap::from([("synthetic.read".into(), count)]),
    }
}

fn stamp_pair(session: &mut Session) {
    let sources = session.recovery.sources[..2]
        .iter()
        .map(|entry| entry.reference.clone())
        .collect::<Vec<_>>();
    for source in sources {
        session
            .recovery
            .reduce(&session.messages, source, 7)
            .unwrap();
    }
}

fn rebuild(
    session: &mut Session,
    policy: &ProjectionProtection,
    durable: usize,
    allowed: bool,
) {
    session.recovery.rebuild(
        &session.messages,
        durable,
        policy,
        allowed,
        "unit",
    );
}

#[test]
fn retained_pending_releases_after_newer_call_and_never_bypasses_commit_barriers()
 {
    let mut session = session(
        [
            tool_pair("OLD_RETAINED"),
            vec![Message::text("user", "outside recent window")],
        ]
        .concat(),
    );
    stamp_pair(&mut session);
    rebuild(&mut session, &policy(1), 3, true);
    assert!(
        session
            .recovery
            .operations
            .iter()
            .all(|op| op.status == ProjectionStatus::Pending)
    );
    assert!(session.recovery.stats.protected_tokens >= "OLD_RETAINED".len());
    // 新一次同名调用使用相同provider ID，旧owner不能跟着新owner继续受保护。
    session.messages.extend(tool_pair("NEW_RETAINED"));
    session
        .messages
        .push(Message::text("user", "outside window"));
    synchronize(&mut session).unwrap();
    rebuild(&mut session, &policy(1), 6, false);
    assert!(
        session
            .recovery
            .operations
            .iter()
            .all(|op| op.status == ProjectionStatus::Pending)
    );
    rebuild(&mut session, &policy(1), 0, true);
    assert!(
        session
            .recovery
            .operations
            .iter()
            .all(|op| op.status == ProjectionStatus::Pending)
    );
    rebuild(&mut session, &policy(1), 6, true);
    assert!(
        session
            .recovery
            .operations
            .iter()
            .all(|op| matches!(op.status, ProjectionStatus::Applied { .. }))
    );
    assert_eq!(session.messages[1].content, "OLD_RETAINED");
    assert_eq!(session.messages[4].content, "NEW_RETAINED");
}

#[test]
fn restored_result_holds_whole_owner_arc_even_with_zero_extra_retention() {
    let mut session = session(
        [
            tool_pair("RESTORED_RESULT"),
            vec![Message::text("user", "tail")],
        ]
        .concat(),
    );
    let source = session.recovery.sources[1].reference.clone();
    session
        .recovery
        .restore(&source, &session.messages)
        .unwrap();
    stamp_pair(&mut session);
    rebuild(&mut session, &policy(0), 3, true);
    assert!(
        session
            .recovery
            .operations
            .iter()
            .all(|op| op.status == ProjectionStatus::Pending)
    );
    // 完整模型响应消费恢复保护后才允许回收。
    session.recovery.restored.clear();
    rebuild(&mut session, &policy(0), 3, true);
    assert!(
        session
            .recovery
            .operations
            .iter()
            .all(|op| matches!(op.status, ProjectionStatus::Applied { .. }))
    );
}

#[test]
fn retention_cannot_override_hard_input_budget_or_modify_raw_evidence() {
    let mut session = session(
        [
            tool_pair(&"LARGE_EVIDENCE ".repeat(1000)),
            vec![Message::text("user", "tail")],
        ]
        .concat(),
    );
    stamp_pair(&mut session);
    rebuild(&mut session, &policy(1), 3, true);
    let raw_digest = digest(&session.messages);
    let builder = ContextBuilder {
        limit: 1000,
        output_reserve: 100,
        margin: 100,
    };
    match builder.build(&session, "", "", &[], &DemoModel) {
        Ok((_, measured)) => assert!(measured <= builder.budget().unwrap()),
        Err(error) => assert!(matches!(error, Error::ContextBudgetExceeded)),
    }
    assert_eq!(digest(&session.messages), raw_digest);
    assert!(
        session
            .recovery
            .operations
            .iter()
            .all(|op| op.status == ProjectionStatus::Pending)
    );
    let wire = session.recovery.clone().into_value().unwrap();
    let recovered = RecoveryState::from_value(wire).unwrap();
    assert_eq!(recovered.operations[0].status, ProjectionStatus::Pending);
    let wire = policy(1).into_value().unwrap();
    assert_eq!(
        ProjectionProtection::from_value(wire)
            .unwrap()
            .tool_retention["synthetic.read"],
        1
    );
}

#[test]
fn per_tool_count_selects_exactly_the_last_n_distinct_owner_arcs() {
    for count in 0..=2 {
        let mut session = session(
            [
                tool_pair("OLDEST"),
                tool_pair("MIDDLE"),
                tool_pair("NEWEST"),
                vec![Message::text("user", "outside window")],
            ]
            .concat(),
        );
        let sources = session.recovery.sources[..6]
            .iter()
            .map(|entry| entry.reference.clone())
            .collect::<Vec<_>>();
        for source in sources {
            session
                .recovery
                .reduce(&session.messages, source, 7)
                .unwrap();
        }
        rebuild(&mut session, &policy(count), 7, true);
        for (ordinal, operation) in
            session.recovery.operations.iter().enumerate()
        {
            assert_eq!(
                operation.status == ProjectionStatus::Pending,
                ordinal >= 6 - count * 2,
                "count={count}, ordinal={ordinal}"
            );
        }
    }
}

#[test]
fn selected_slot_holds_other_tool_in_same_owner_and_counts_protection_once() {
    let mut messages = tool_pair("SELECTED");
    messages[0].calls.push(ToolCall {
        id: "sibling".into(),
        name: "other.read".into(),
        arguments: json!({}),
    });
    let mut sibling = Message::text("tool", "SIBLING");
    sibling.call_id = Some("sibling".into());
    messages.push(sibling);
    messages.push(Message::text("user", "tail"));
    let mut session = session(messages);
    for ordinal in 0..3 {
        let source = session.recovery.sources[ordinal].reference.clone();
        session
            .recovery
            .reduce(&session.messages, source, 7)
            .unwrap();
    }
    let source = session.recovery.sources[1].reference.clone();
    session
        .recovery
        .restore(&source, &session.messages)
        .unwrap();
    session
        .recovery
        .reduce(&session.messages, source, 7)
        .unwrap();
    rebuild(&mut session, &policy(1), 4, true);
    assert!(
        session
            .recovery
            .operations
            .iter()
            .all(|op| op.status == ProjectionStatus::Pending)
    );
    let expected: usize = session
        .messages
        .iter()
        .map(|message| message.content.len())
        .sum();
    assert_eq!(session.recovery.stats.protected_tokens, expected);
}
