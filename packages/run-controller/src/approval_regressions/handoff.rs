//! 真实事故：普通会话调用交接时错误地索引Task，导致协调器panic。
use super::*;

#[tokio::test]
async fn handoff_rejects_non_task_subjects_before_approval_or_mutation() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for internal in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let (mut engine, mut spec, _registrations) =
                    fixture(root.path());
                spec.name = "agent.handoff".into();
                spec.generation = 0;
                spec.permission = Permission::Manage;
                spec.input = json!({
                    "type": "object",
                    "properties": {"agent": {"type": "integer"}},
                    "required": ["agent"],
                    "additionalProperties": false,
                });
                let task = engine.snapshot.tasks.remove(&2).unwrap();
                let subject = if internal {
                    engine
                        .snapshot
                        .internal_executions
                        .insert(2, task.execution);
                    ExecutionSubject::Subagent(2)
                } else {
                    engine.snapshot.turns.insert(
                        2,
                        ConversationTurn {
                            execution: task.execution,
                            session: 4,
                        },
                    );
                    ExecutionSubject::ConversationTurn(2)
                };
                let run = engine.snapshot.runs.get_mut(&3).unwrap();
                run.subject = subject;
                run.tools = vec![spec.clone()];
                let before = serde_json::to_value(&engine.snapshot).unwrap();
                for approved in [false, true] {
                    let result = authorize(
                        &mut engine,
                        &spec,
                        &ToolCall {
                            id: "handoff-incident".into(),
                            name: spec.name.clone(),
                            arguments: json!({"agent": 1}),
                        },
                        approved,
                    );
                    assert!(
                        matches!(result, Err(Error::InvalidTransition(ref text))
                    if text == "agent.handoff requires an explicit Task")
                    );
                    let mut after =
                        serde_json::to_value(&engine.snapshot).unwrap();
                    let audit = engine.snapshot.approval.audit.last().unwrap();
                    assert_eq!(audit.tool, "agent.handoff");
                    assert_eq!(audit.decision, "deny");
                    // 允许拒绝审计及发布序号变化，业务与权限状态须完整保持。
                    after["approval"]["audit"] =
                        before["approval"]["audit"].clone();
                    after["sequence"] = before["sequence"].clone();
                    assert_eq!(
                        after, before,
                        "拒绝交接须保留主体、权限域及交互状态",
                    );
                }
                engine.client.application().shutdown().await.unwrap();
            }
        })
        .await;
}
