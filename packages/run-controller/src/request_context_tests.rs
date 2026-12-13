//! 2026-12-07：准备阶段失败与请求准入快照的生命周期回归。
use super::*;
use crate::context::RuntimeContextBuilderExt;
use crate::*;

fn stage(engine: &mut Engine, text: &str) {
    let session = Session {
        id: 4,
        messages: vec![Message::text("user", text)],
        summaries: vec![],
        context_tokens: 0,
        context_revision: 0,
        recovery: RecoveryState::default(),
    };
    let projected = ContextBuilder {
        limit: 32_768,
        output_reserve: 4096,
        margin: 1024,
    }
    .materialize_frozen(&session, text, text, &[], &DemoModel, "test")
    .unwrap();
    engine.snapshot.sessions.insert(4, session);
    engine.controls.get_mut(&3).unwrap().context_materialization =
        Some(PendingContext {
            session: 4,
            revision: 0,
            epoch: 0,
            materialization: Some(Box::new(projected.materialization)),
        });
    engine
        .snapshot
        .runs
        .get_mut(&3)
        .unwrap()
        .requests
        .push(RequestRecord {
            thinking: None,
            parent_request: None,
            failure: None,
            selection: Default::default(),
            context_usage: None,
            usage: None,
            instructions: None,
            finish: None,
            model: "test".into(),
            system_prompt: text.into(),
            tools: vec![].into(),
            context_revision: 0,
            runtime_context: text.into(),
        });
}

fn begin(engine: &mut Engine, cancel: CancellationToken) {
    let (reply, _) = oneshot::channel();
    engine.request_control(
        3,
        Operation::Begin {
            lease: 1,
            index: 0,
            cancel,
            reply,
        },
    );
}

#[tokio::test]
async fn begin_keeps_admitted_snapshot_after_timeout_without_output() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            let text = root.path().display().to_string();
            stage(&mut engine, &text);
            assert!(
                engine.snapshot.sessions[&4].recovery.materialized.is_none()
            );
            let cancel = CancellationToken::new();
            begin(&mut engine, cancel.clone());
            assert!(engine.controls[&3].request.is_some());
            let admitted = serde_json::to_value(
                &engine.snapshot.sessions[&4].recovery.materialized,
            )
            .unwrap();
            assert_eq!(
                engine.snapshot.sessions[&4]
                    .recovery
                    .materialized
                    .as_ref()
                    .unwrap()
                    .runtime[0]
                    .content,
                text
            );
            // 无模型输出的超时结束只清理请求登记，已准入快照继续供重试使用。
            cancel.cancel();
            let (reply, _) = oneshot::channel();
            engine.request_control(
                3,
                Operation::End {
                    lease: 1,
                    index: 0,
                    reply,
                },
            );
            assert_eq!(
                serde_json::to_value(
                    &engine.snapshot.sessions[&4].recovery.materialized,
                )
                .unwrap(),
                admitted
            );
            assert!(engine.controls[&3].context_materialization.is_none());
        })
        .await;
}

#[tokio::test]
async fn early_cancel_and_stale_revision_keep_snapshot_unpublished() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            stage(&mut engine, &root.path().display().to_string());
            let cancel = CancellationToken::new();
            cancel.cancel();
            begin(&mut engine, cancel);
            assert!(engine.controls[&3].request.is_none());
            assert!(
                engine.snapshot.sessions[&4].recovery.materialized.is_none()
            );
            engine
                .snapshot
                .sessions
                .get_mut(&4)
                .unwrap()
                .context_revision += 1;
            begin(&mut engine, CancellationToken::new());
            assert!(engine.controls[&3].request.is_none());
            assert!(
                engine.snapshot.sessions[&4].recovery.materialized.is_none()
            );
            assert!(engine.controls[&3].context_materialization.is_some());
        })
        .await;
}

#[tokio::test]
async fn workspace_notice_is_consumed_only_by_its_admitted_agent() {
    use magumu_session_api::{
        WorkspaceDiagnostic, WorkspaceFailure, WorkspaceOperation,
    };

    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            stage(&mut engine, "next input");
            let diagnostic = WorkspaceDiagnostic {
                path: root.path().display().to_string(),
                reason: WorkspaceFailure::Missing,
                operation: WorkspaceOperation::OpenWorkspace,
            };
            engine.snapshot.workspace_recoveries =
                std::collections::BTreeMap::from([
                    (1, diagnostic.clone()),
                    (8, diagnostic.clone()),
                ]);
            let rejected = CancellationToken::new();
            rejected.cancel();
            begin(&mut engine, rejected);
            assert_eq!(engine.snapshot.workspace_recoveries[&1], diagnostic);
            begin(&mut engine, CancellationToken::new());
            assert!(!engine.snapshot.workspace_recoveries.contains_key(&1));
            assert_eq!(engine.snapshot.workspace_recoveries[&8], diagnostic);
            begin(&mut engine, CancellationToken::new());
            assert_eq!(engine.snapshot.workspace_recoveries.len(), 1);
            engine.client.application().shutdown().await.unwrap();
        })
        .await;
}
