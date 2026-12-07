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
