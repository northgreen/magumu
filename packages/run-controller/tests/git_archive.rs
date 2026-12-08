//! Git进程在独立集成测试二进制运行，避免fork暂持其他单测的Journal锁。
use magumu_context::ProjectIdentityExt;
use magumu_knowledge as knowledge;
use magumu_run_controller::knowledge::KnowledgeRuntime;
use magumu_run_controller::retrieval::GitConfig;
use magumu_run_controller::*;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    path::Path,
    rc::Rc,
};
use tokio_util::sync::CancellationToken;
async fn git(root: &Path, args: &[&str]) {
    let output = tokio::process::Command::new("git")
        .current_dir(root)
        .args(args)
        .env("GIT_AUTHOR_DATE", "2026-11-21T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-11-21T00:00:00Z")
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
#[tokio::test]
async fn real_git_archive_is_shared_deduplicated_authorized_and_never_resurrected()
 {
    tokio::task::LocalSet::new().run_until(check_git()).await;
}
async fn check_git() {
    let root = tempfile::tempdir().unwrap();
    git(root.path(), &["init", "--quiet"]).await;
    git(
        root.path(),
        &[
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@local",
            "commit",
            "--allow-empty",
            "-m",
            "fixture architecture decision 2026",
        ],
    )
    .await;
    let path = root.path().join("knowledge.sqlite3");
    let project = knowledge::ProjectIdentity {
        repository: "fixture".into(),
        scope: "repository".into(),
    };
    let runtime = KnowledgeRuntime::open(&path, project.clone()).unwrap();
    let config = GitConfig {
        limit: 10,
        before_unix_seconds: 1_800_000_000,
        timeout_ms: 2000,
    };
    assert_eq!(
        runtime
            .index_git(root.path(), &config, CancellationToken::new())
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        runtime
            .index_git(root.path(), &config, CancellationToken::new())
            .await
            .unwrap(),
        1
    );
    assert!(
        runtime
            .store
            .search_originals("stranger", "architecture", 10)
            .unwrap()
            .is_empty()
    );
    let app = Application::new();
    app.start().await.unwrap();
    let mut settings = AgentSettings::demo();
    settings.roles[0]
        .tools
        .extend(["ctx_search".into(), "ctx_expand".into()]);
    settings.roles[0].tools.sort();
    settings.roles[0].tools.dedup();
    let models = BTreeMap::from([(
        "test".into(),
        Rc::new(ScriptedModel(RefCell::new(VecDeque::from([Ok(vec![
            ModelEvent::Text("done".into()),
            ModelEvent::Finished,
        ])])))) as Rc<dyn Model>,
    )]);
    let client = start_with_knowledge(
        app.clone(),
        settings,
        models,
        Tools::default(),
        Journal::memory(),
        Snapshot::default(),
        runtime.clone(),
    )
    .unwrap()
    .client;
    client.snapshot().await.unwrap();
    let agent = client
        .command(Command::CreateAgent {
            name: "archive-reader".into(),
            role: "implementer".into(),
            model: "test".into(),
            workspace: root.path().into(),
        })
        .await
        .unwrap();
    let task = client
        .command(Command::CreateTask {
            title: "inspect archive".into(),
            acceptance: "visible source".into(),
            parent: None,
            dependencies: vec![],
        })
        .await
        .unwrap();
    client
        .command(Command::Assign {
            task,
            agent,
            revision: 0,
        })
        .await
        .unwrap();
    let principal = format!(
        "{}:{agent}:{task}",
        ProjectIdentity::workspace(root.path()).id
    );
    let hits = runtime
        .store
        .search_originals(&principal, "architecture", 10)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].source.session, "git_commit");
    assert_eq!(hits[0].source.digest.len(), 64);
    use knowledge::ConditionChecker;
    let checker = magumu_run_controller::knowledge::conditions::Conditions {
        application: app.clone(),
        root: root.path().into(),
        bindings: vec![magumu_run_controller::retrieval::ConditionBinding {
            checker: "git_ref".into(),
            interface: "builtin".into(),
            tools: vec!["git.read".into()],
            http_origins: vec![],
            timeout_ms: 1000,
            interval_ms: 1000,
        }],
    };
    assert!(
        checker
            .check(
                knowledge::Condition {
                    checker: "git_ref".into(),
                    arguments: BTreeMap::from([
                        ("reference".into(), "HEAD".into()),
                        ("oid".into(), hits[0].source.message.clone())
                    ])
                },
                CancellationToken::new()
            )
            .await
            .unwrap()
            .evidence
            .is_some()
    );
    assert!(
        runtime.store.list(&principal).unwrap().is_empty(),
        "派生档案不能变成事实"
    );
    let second = KnowledgeRuntime::open(&path, project).unwrap();
    assert!(
        second
            .store
            .original_inventory()
            .unwrap()
            .iter()
            .any(|o| o.source == hits[0].source)
    );
    runtime.forget_source(&hits[0].source).unwrap();
    assert!(
        runtime
            .store
            .search_originals(&principal, "architecture", 10)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        second
            .index_git(root.path(), &config, CancellationToken::new())
            .await
            .unwrap(),
        0
    );
    let empty = tempfile::tempdir().unwrap();
    assert!(matches!(
        second
            .index_git(empty.path(), &config, CancellationToken::new())
            .await,
        Err(Error::Knowledge(knowledge::Error::Unsupported(_)))
    ));
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
}
