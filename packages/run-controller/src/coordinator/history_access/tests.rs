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
