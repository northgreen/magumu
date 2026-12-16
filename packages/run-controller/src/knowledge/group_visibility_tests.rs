//! 群撤员后的真实知识库原文、检索与共享事实撤权回归。
//! 仅使用临时 SQLite 与同步来源摄取，覆盖十六组生成身份，无模型请求。
use super::*;
use crate::collaboration::{
    Budget, Delivery, DeliveryState, GroupMessage, Origin, Principal,
};
use proptest::prelude::*;

struct Fixture {
    snapshot: Snapshot,
    agent: Agent,
    task: Task,
    group: Id,
    secret: String,
    control: String,
}

/// 工作历史同时保存群来源和个人对照，只有群消息登记 Origin。
fn fixture(path: &Path, base: Id, prefix: &str) -> Fixture {
    let (mut agent, mut session, mut task, mut snapshot) =
        super::authority_tests::fixture();
    agent.id = base + 1;
    agent.session = base + 2;
    agent.current = Some(base + 3);
    agent.queue.clear();
    agent.name = format!("{prefix}reader");
    agent.workspace = path.into();
    task.execution.id = base + 3;
    task.execution.assigned = Some(agent.id);
    let secret = format!("{prefix}groupsecret");
    let control = format!("{prefix}privatecontrol");
    session.id = agent.session;
    session.messages = vec![
        Message::text("user", &secret),
        Message::text("user", &control),
    ];
    session.recovery = RecoveryState {
        project: ProjectIdentity::session_workspace(path),
        next_message: base + 30,
        ..Default::default()
    };
    synchronize(&mut session).unwrap();

    let mut manager = agent.clone();
    manager.id = base + 4;
    manager.name = format!("{prefix}manager");
    manager.session = base + 5;
    manager.current = None;
    let manager_session = Session {
        id: manager.session,
        messages: vec![],
        summaries: vec![],
        context_tokens: 0,
        context_revision: 0,
        recovery: RecoveryState {
            project: ProjectIdentity::session_workspace(path),
            ..Default::default()
        },
    };
    snapshot.agents = BTreeMap::from([
        (agent.id, agent.clone()),
        (manager.id, manager.clone()),
    ]);
    snapshot.sessions = BTreeMap::from([
        (session.id, session.clone()),
        (manager_session.id, manager_session),
    ]);
    snapshot.tasks = BTreeMap::from([(task.id, task.clone())]);
    let group = base + 10;
    snapshot
        .collaboration
        .create(
            group,
            format!("{prefix}group"),
            manager.id,
            vec![agent.id],
            Budget {
                max_hops: 2,
                max_deliveries: 4,
            },
            &Principal::User,
        )
        .unwrap();
    let member = snapshot
        .collaboration
        .group(group)
        .unwrap()
        .members
        .iter()
        .find(|member| member.agent == agent.id)
        .unwrap();
    assert!(member.explicit && member.effective());
    let message = base + 11;
    snapshot
        .collaboration
        .insert_post(GroupMessage {
            id: message,
            group,
            author: Principal::User,
            text: secret.clone(),
            blocks: vec![],
            reply_to: None,
            root: message,
            hops: 0,
            deliveries: vec![Delivery {
                agent: agent.id,
                session: session.id,
                input: base + 12,
                state: DeliveryState::Inserted { ordinal: 0 },
            }],
            created_ms: base,
        })
        .unwrap();
    snapshot.collaboration.origins.push(Origin {
        session: session.id,
        ordinal: 0,
        group,
        message,
    });
    Fixture {
        snapshot,
        agent,
        task,
        group,
        secret,
        control,
    }
}

/// 使用摄取所得稳定来源调用公开存储读取，核对实际正文。
fn assert_original(
    runtime: &KnowledgeRuntime,
    principal: &str,
    source: &knowledge::SourceRef,
    text: &str,
) {
    let original = runtime.store.original(principal, source).unwrap();
    assert_eq!(&original.source, source);
    let payload: serde_json::Value =
        serde_json::from_str(&original.payload).unwrap();
    assert_eq!(payload["content"].as_str(), Some(text));
}

fn source_at(
    runtime: &KnowledgeRuntime,
    session: &Session,
    ordinal: usize,
) -> knowledge::SourceRef {
    let entry = session
        .recovery
        .sources
        .iter()
        .find(|entry| entry.ordinal == ordinal)
        .unwrap();
    runtime.source(&entry.reference).unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn removal_revokes_stored_group_evidence_and_preserves_private_history(
        base in 100u64..1_000_000,
        prefix in "[a-z]{8,20}",
    ) {
        let directory = tempfile::tempdir().unwrap();
        let mut fixture = fixture(directory.path(), base, &prefix);
        let runtime = KnowledgeRuntime::open(
            &directory.path().join("knowledge.sqlite3"),
            knowledge::ProjectIdentity {
                repository: ProjectIdentity::workspace(directory.path()).id,
                scope: format!("{prefix}repository"),
            },
        ).unwrap();
        runtime.ingest(&fixture.snapshot).unwrap();
        runtime.refresh(&fixture.snapshot);
        let session = &fixture.snapshot.sessions[&fixture.agent.session];
        let group_source = source_at(&runtime, session, 0);
        let private_source = source_at(&runtime, session, 1);
        assert_ne!(group_source, private_source);
        let model = principal(&fixture.agent, &fixture.task);
        let facts = fact_principal(&fixture.agent, &fixture.task);
        assert_original(&runtime, &model, &group_source, &fixture.secret);
        assert_original(&runtime, &model, &private_source, &fixture.control);
        let hits = runtime.store.search_originals(
            &model, &fixture.secret, 10,
        ).unwrap();
        assert!(hits.iter().any(|hit| hit.source == group_source));

        // 维护主体经真实 write 发布共享事实，project_evidence 由存储自动登记。
        runtime.maintenance_authority(true);
        let fact = runtime.store.write("maintenance", knowledge::Draft {
            kind: knowledge::EntryKind::Memory(knowledge::Category::Architecture),
            content: format!("{prefix}sharedfact"),
            sources: vec![group_source.clone()],
        }).unwrap();
        assert!(runtime.store.project_evidence().unwrap().contains(&group_source));
        runtime.refresh(&fixture.snapshot);
        assert_eq!(runtime.store.get(&facts, fact.id).unwrap().content, fact.content);
        assert_original(&runtime, &facts, &group_source, &fixture.secret);
        assert_original(&runtime, "maintenance", &group_source, &fixture.secret);

        // 使用当前 CAS 撤员，保留原工作历史及稳定来源，随后同步刷新许可。
        let before = fixture.snapshot.sessions[&fixture.agent.session].clone();
        let revision = fixture.snapshot.collaboration.group(fixture.group)
            .unwrap().revision;
        fixture.snapshot.collaboration.remove_member(
            fixture.group, revision, fixture.agent.id, &Principal::User,
        ).unwrap();
        runtime.refresh(&fixture.snapshot);
        let retained = &fixture.snapshot.sessions[&fixture.agent.session];
        assert_eq!(retained.messages.len(), before.messages.len());
        assert_eq!(
            serde_json::to_value(retained).unwrap(),
            serde_json::to_value(&before).unwrap(),
        );
        assert_eq!(source_at(&runtime, retained, 0), group_source);
        assert_eq!(source_at(&runtime, retained, 1), private_source);

        // KnowledgeStore 的精确权限错误类型为 knowledge::Error::Denied。
        assert_eq!(runtime.store.original(&model, &group_source).unwrap_err(),
            knowledge::Error::Denied);
        assert_eq!(runtime.store.original(&facts, &group_source).unwrap_err(),
            knowledge::Error::Denied);
        assert_eq!(runtime.store.get(&facts, fact.id).unwrap_err(),
            knowledge::Error::Denied);
        assert!(runtime.store.search_originals(
            &model, &fixture.secret, 10,
        ).unwrap().is_empty());
        assert!(runtime.store.search_originals(
            &facts, &fixture.secret, 10,
        ).unwrap().is_empty());
        assert_original(&runtime, &model, &private_source, &fixture.control);
        assert_original(&runtime, &facts, &private_source, &fixture.control);
        assert!(runtime.store.search_originals(
            &model, &fixture.control, 10,
        ).unwrap().iter().any(|hit| hit.source == private_source));

        // 共享证据仍在库中；撤权由实时成员规则完成，维护主体保留原权限。
        assert!(runtime.store.project_evidence().unwrap().contains(&group_source));
        assert_original(&runtime, "maintenance", &group_source, &fixture.secret);
        assert_original(&runtime, "maintenance", &private_source, &fixture.control);
        assert_eq!(runtime.store.get("maintenance", fact.id).unwrap().content,
            fact.content);
    }
}

#[test]
fn retained_grants_require_exact_metadata_and_live_membership() {
    let directory = tempfile::tempdir().unwrap();
    let mut fixture = fixture(directory.path(), 100, "retained");
    let runtime = KnowledgeRuntime::open(
        Path::new(":memory:"),
        super::authority_tests::project(),
    )
    .unwrap();
    let cold = fixture.agent.session;
    let session = fixture.snapshot.sessions.get_mut(&cold).unwrap();
    session.messages[0].run = Some(200);
    let mut output = Message::text("assistant", "x".repeat(1024 * 1024));
    output.run = Some(200);
    session.messages.push(output);
    session
        .messages
        .push(Message::text("user", "journal tombstone"));
    session.recovery.sources.clear();
    synchronize(session).unwrap();
    let group = source_at(&runtime, session, 0);
    let private = source_at(&runtime, session, 1);
    let same_run = source_at(&runtime, session, 2);
    let deleted = source_at(&runtime, session, 3);
    let deleted_ref = runtime.agent_source(&deleted).unwrap();
    runtime.ingest(&fixture.snapshot).unwrap();
    runtime.maintenance_authority(true);
    let fact = runtime
        .store
        .write(
            "maintenance",
            knowledge::Draft {
                kind: knowledge::EntryKind::Memory(
                    knowledge::Category::Architecture,
                ),
                content: "retained shared fact".into(),
                sources: vec![same_run.clone()],
            },
        )
        .unwrap();

    let (journal, mut snapshot) = reopen_with_missing_body(
        &directory.path().join("retained.jsonl"),
        &mut fixture,
        &deleted_ref,
    );

    let principal = principal(&fixture.agent, &fixture.task);
    let fact_principal = fact_principal(&fixture.agent, &fixture.task);
    runtime.refresh(&snapshot);
    assert_denied(&runtime, &principal, &private);

    let candidates = runtime.retained_source_candidates(&snapshot);
    let without_origins =
        RetainedSources::read(&journal, candidates, &[]).unwrap();
    runtime.install_retained_sources(&snapshot, without_origins);
    assert_denied(&runtime, &principal, &same_run);
    assert_original(&runtime, &principal, &private, &fixture.control);

    let candidates = runtime.retained_source_candidates(&snapshot);
    let proof =
        RetainedSources::read(&journal, candidates, &[(cold, 0)]).unwrap();
    runtime.install_retained_sources(&snapshot, proof);
    assert_original(&runtime, &principal, &group, &fixture.secret);
    runtime.store.check_original(&principal, &same_run).unwrap();
    assert_eq!(
        runtime.store.get(&fact_principal, fact.id).unwrap().id,
        fact.id
    );
    assert_denied(&runtime, &principal, &deleted);
    assert_rejects_changed_identity(
        &runtime,
        &snapshot,
        fixture.agent.id,
        &private,
    );

    let revision = snapshot
        .collaboration
        .group(fixture.group)
        .unwrap()
        .revision;
    snapshot
        .collaboration
        .remove_member(
            fixture.group,
            revision,
            fixture.agent.id,
            &Principal::User,
        )
        .unwrap();
    runtime.refresh(&snapshot);
    assert_denied(&runtime, &principal, &group);
    assert_denied(&runtime, &principal, &same_run);
    assert_eq!(
        runtime.store.get(&fact_principal, fact.id).unwrap_err(),
        knowledge::Error::Denied
    );
    assert_original(&runtime, &principal, &private, &fixture.control);
    runtime.forget_source(&private).unwrap();
    assert_eq!(
        runtime
            .store
            .check_original(&principal, &private)
            .unwrap_err(),
        knowledge::Error::DeletedSource
    );
}

#[tokio::test]
async fn startup_grants_retained_knowledge_without_journal_body_chunks() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let mut fixture = fixture(directory.path(), 100, "retained");
            let runtime = KnowledgeRuntime::open(
                &directory.path().join("knowledge.sqlite3"),
                super::authority_tests::project(),
            )
            .unwrap();
            let cold = fixture.agent.session;
            let session = fixture.snapshot.sessions.get_mut(&cold).unwrap();
            session.messages[0].run = Some(200);
            let mut reply = Message::text("assistant", "same run");
            reply.run = Some(200);
            session.messages.push(reply);
            session.messages.push(Message::text("user", "deleted"));
            session.recovery.sources.clear();
            synchronize(session).unwrap();
            let same_run = source_at(&runtime, session, 2);
            let deleted = source_at(&runtime, session, 3);
            runtime.ingest(&fixture.snapshot).unwrap();

            let (journal, snapshot) = reopen_with_missing_body(
                &directory.path().join("journal.jsonl"),
                &mut fixture,
                &runtime.agent_source(&deleted).unwrap(),
            );
            let principal = principal(&fixture.agent, &fixture.task);
            runtime.refresh(&snapshot);
            assert_denied(&runtime, &principal, &same_run);

            let app = Application::new();
            app.start().await.unwrap();
            let client = crate::coordinator::start_with_knowledge(
                app.clone(),
                AgentSettings::demo(),
                BTreeMap::from([(
                    "demo".into(),
                    Rc::new(DemoModel) as Rc<dyn Model>,
                )]),
                Tools::in_application(app.clone()),
                journal,
                snapshot,
                runtime.clone(),
            )
            .unwrap()
            .runtime;
            client.wait_ready().await.unwrap();
            assert_original(&runtime, &principal, &same_run, "same run");
            assert_denied(&runtime, &principal, &deleted);
            app.shutdown().await.unwrap();
        })
        .await;
}

fn reopen_with_missing_body(
    path: &Path,
    fixture: &mut Fixture,
    deleted: &SourceRef,
) -> (crate::journal::Journal, Snapshot) {
    use crate::journal::Journal;

    let snapshot = &mut fixture.snapshot;
    // Persist without an explicit origin reference so this session stays cold.
    let collaboration = std::mem::take(&mut snapshot.collaboration);
    let cold = fixture.agent.session;
    let session = snapshot.sessions.get_mut(&cold).unwrap();
    session.recovery.deleted_sources.push(deleted.message);
    fixture.agent.session = 220;
    snapshot.sessions.insert(
        220,
        Session {
            id: 220,
            messages: vec![],
            summaries: vec![],
            recovery: Default::default(),
            context_tokens: 0,
            context_revision: 0,
        },
    );
    snapshot
        .agents
        .insert(fixture.agent.id, fixture.agent.clone());
    snapshot.next_id = 300;
    let (mut journal, _) = Journal::open(path).unwrap();
    journal.append(snapshot).unwrap();
    drop(journal);

    let db = rusqlite::Connection::open(path.with_extension("sqlite")).unwrap();
    assert!(
        db.execute("DELETE FROM chunks WHERE session=?1", [cold.to_be_bytes()])
            .unwrap()
            > 0
    );
    // Legacy metadata predates the presentation header. The exact Run
    // association must still be provable without reading archived chunks.
    assert!(
        db.execute(
            "UPDATE messages SET source=CAST(json_remove(CAST(source AS TEXT),
         '$.presentation') AS BLOB) WHERE session=?1",
            [cold.to_be_bytes()],
        )
        .unwrap()
            > 0
    );
    drop(db);
    let (journal, mut snapshot) = Journal::open_referenced(path).unwrap();
    assert!(journal.retained_sessions().contains(&cold));
    assert!(!snapshot.sessions.contains_key(&cold));
    snapshot.collaboration = collaboration;
    (journal, snapshot)
}

fn assert_denied(
    runtime: &KnowledgeRuntime,
    principal: &str,
    source: &knowledge::SourceRef,
) {
    assert_eq!(
        runtime.store.check_original(principal, source).unwrap_err(),
        knowledge::Error::Denied
    );
}

fn assert_rejects_changed_identity(
    runtime: &KnowledgeRuntime,
    snapshot: &Snapshot,
    agent: Id,
    valid: &knowledge::SourceRef,
) {
    let original = runtime.agent_source(valid).unwrap();
    let mut digest = original.clone();
    digest.digest ^= 1;
    let mut part = original.clone();
    part.part = magumu_session_api::SourcePart::Content;
    let mut project = original.clone();
    project.project.id = "another-project".into();
    let mut call = original;
    call.call = Some(magumu_session_api::SourceCall {
        owner: call.message,
        slot: 0,
        provider_id: "unverified".into(),
    });
    for source in [digest, part, project, call] {
        let source = runtime.source(&source).unwrap();
        assert!(!runtime.group_source_allowed(snapshot, agent, &source));
    }
}
