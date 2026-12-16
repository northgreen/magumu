//! 来源授权在原文加载前后保持当前身份与修订。
use super::*;

#[tokio::test]
async fn grant_rejects_forged_sources_policy_changes_and_clear() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            let mut session = Session {
                id: 4,
                messages: vec![Message::text("user", "private source")],
                summaries: Vec::new(),
                context_tokens: 0,
                context_revision: 7,
                recovery: RecoveryState::default(),
            };
            session.recovery.project = ProjectIdentity {
                id: "project".into(),
            };
            synchronize(&mut session).unwrap();
            let source = session.recovery.sources[0].clone();
            engine.snapshot.sessions.insert(4, session);
            let request = HistoryReadCheck {
                agent: 1,
                expected: None,
                sources: vec![source.clone()],
            };
            let grant = engine.history_read_grant(request).unwrap();
            assert_eq!(grant.session, 4);
            assert_eq!(grant.context_revision, 7);
            let mut check = HistoryReadCheck {
                agent: 1,
                expected: Some(grant.clone()),
                sources: vec![source],
            };
            check.sources[0].reference.digest ^= 1;
            assert!(matches!(
                engine.history_read_grant(check.clone()),
                Err(Error::Recovery(RecoveryError::SourceChanged))
            ));
            check.sources[0].reference.digest ^= 1;
            engine.snapshot.approval.revision += 1;
            assert!(matches!(
                engine.history_read_grant(check.clone()),
                Err(Error::Conflict { .. })
            ));
            engine.snapshot.approval.revision -= 1;
            engine
                .snapshot
                .sessions
                .get_mut(&4)
                .unwrap()
                .recovery
                .deleted_sources
                .push(check.sources[0].reference.message);
            assert!(matches!(
                engine.history_read_grant(check.clone()),
                Err(Error::Recovery(RecoveryError::SourceDeleted))
            ));
            engine.snapshot.agents.get_mut(&1).unwrap().session = 9;
            engine.snapshot.sessions.insert(
                9,
                Session {
                    id: 9,
                    messages: vec![],
                    summaries: vec![],
                    context_tokens: 0,
                    context_revision: 0,
                    recovery: RecoveryState::default(),
                },
            );
            assert!(matches!(
                engine.history_read_grant(check),
                Err(Error::PermissionDenied(_))
            ));
            engine.client.shutdown().await.unwrap();
            assert_eq!(
                engine.client.application().executor().live_endpoints(),
                0
            );
        })
        .await;
}

#[tokio::test]
async fn exact_tool_result_preserves_the_record_and_rejects_stale_bindings() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use magumu_session_api::history_access::{
                HistoryToolLookup, HistoryToolPresentations,
                MAX_TOOL_PRESENTATION_SOURCES,
            };
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            let record = archived_execution();
            let mut owner = Message::text("assistant", "");
            owner.run = Some(record.run);
            owner.calls.push(ToolCall {
                id: record.id.clone(),
                name: record.name.clone(),
                arguments: record.arguments.clone(),
            });
            let mut result = Message::text("tool", "stored presentation text");
            result.run = owner.run;
            result.call_id = Some(record.id.clone());
            let mut session = Session {
                id: 4,
                messages: vec![owner.clone(), result],
                summaries: Vec::new(),
                context_tokens: 0,
                context_revision: 7,
                recovery: RecoveryState::default(),
            };
            session.recovery.project.id = "project".into();
            synchronize(&mut session).unwrap();
            let source = session.recovery.sources[1].clone();
            let owner_id = session.recovery.sources[0].reference.message;
            engine.snapshot.sessions.insert(session.id, session);
            engine.snapshot.run_sessions.insert(record.run, 4);
            let mut unrelated = record.clone();
            unrelated.run += 1;
            unrelated.tool_generation += 1;
            engine.snapshot.tools.extend([unrelated, record.clone()]);
            let grant = engine
                .history_read_grant(HistoryReadCheck {
                    agent: record.agent,
                    expected: None,
                    sources: vec![],
                })
                .unwrap();
            let request = HistoryToolLookup {
                grant,
                result: source,
            };
            let presentations = HistoryToolPresentations {
                grant: request.grant.clone(),
                sources: vec![request.result.clone()],
            };
            let mut large_batch = presentations.clone();
            large_batch.sources =
                vec![request.result.clone(); MAX_TOOL_PRESENTATION_SOURCES + 1];
            assert!(matches!(
                engine.history_tool_presentations(large_batch),
                Err(Error::InvalidArguments(_))
            ));
            let records = engine
                .history_tool_presentations(presentations.clone())
                .unwrap();
            let header = records[0].as_ref().unwrap();
            assert_eq!(header.owner.reference.message, owner_id);
            assert_eq!(header.run, record.run);
            assert_eq!(header.name, record.name);
            let arguments: serde_json::Value =
                serde_json::from_str(header.arguments.as_deref().unwrap())
                    .unwrap();
            assert_eq!(arguments, record.arguments);
            let found = engine
                .history_tool_record(request.clone())
                .unwrap()
                .unwrap();
            assert_eq!(found.owner.reference.message, owner_id);
            assert_eq!(found.execution, record);

            let mut forged = request.clone();
            forged.result.reference.call.as_mut().unwrap().slot += 1;
            assert!(matches!(
                engine.history_tool_presentations(HistoryToolPresentations {
                    grant: request.grant.clone(),
                    sources: vec![forged.result.clone()],
                }),
                Err(Error::Recovery(RecoveryError::SourceChanged))
            ));
            assert!(matches!(
                engine.history_tool_record(forged),
                Err(Error::Recovery(RecoveryError::SourceChanged))
            ));
            engine.snapshot.run_sessions.insert(record.run, 5);
            assert!(matches!(
                engine
                    .history_tool_presentations(presentations.clone())
                    .unwrap()
                    .as_slice(),
                [None]
            ));
            assert!(matches!(
                engine.history_tool_record(request.clone()),
                Err(Error::Recovery(RecoveryError::SourceChanged))
            ));
            engine.snapshot.run_sessions.insert(record.run, 4);

            let session = engine.snapshot.sessions.get_mut(&4).unwrap();
            session.messages.push(owner);
            synchronize(session).unwrap();
            assert!(matches!(
                engine.history_tool_record(request.clone()),
                Err(Error::Recovery(RecoveryError::SourceChanged))
            ));
            assert!(matches!(
                engine
                    .history_tool_presentations(presentations.clone())
                    .unwrap()
                    .as_slice(),
                [None]
            ));
            let session = engine.snapshot.sessions.get_mut(&4).unwrap();
            session.recovery.deleted_sources.push(owner_id);
            assert!(matches!(
                engine.history_tool_presentations(presentations),
                Err(Error::Recovery(RecoveryError::SourceDeleted))
            ));
            assert!(matches!(
                engine.history_tool_record(request),
                Err(Error::Recovery(RecoveryError::SourceDeleted))
            ));
            engine.client.shutdown().await.unwrap();
        })
        .await;
}

fn archived_execution() -> ToolExecution {
    ToolExecution {
        agent: 1,
        run: 6,
        id: "reused-provider-id".into(),
        name: "fixture".into(),
        arguments: serde_json::json!({"filename": "fixture.txt"}),
        tool_session: Some("original-registration-session".into()),
        tool_generation: 17,
        approval: None,
        state: "failed".into(),
        output: Some(serde_json::json!({"partial": [1, 2]})),
        error: Some(Error::PermissionDenied("original tool error".into())),
        progress: String::new(),
        started_ms: 10,
        finished_ms: Some(20),
    }
}
