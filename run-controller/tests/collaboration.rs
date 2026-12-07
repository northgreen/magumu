//! 真实群投递、私有会话撤权投影及恢复闭环，全部数据留在临时根。
use futures_util::FutureExt;
use magumu_collaboration::CollaborationMessagesExt;
use magumu_collaboration::CollaborationStateExt;
use magumu_run_controller::collaboration::{
    Action, Budget, DeliveryBlock, DeliveryState, Failure, GroupMessage,
    Mention, Origin, Principal,
};
use magumu_run_controller::*;
use proptest::prelude::*;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

type DiskEvidence = std::result::Result<(Snapshot, Snapshot), String>;

struct RequestEvidence {
    request: ModelRequest,
    disk: DiskEvidence,
}

struct RecordingModel {
    name: &'static str,
    path: PathBuf,
    secret: String,
    requests: RefCell<Vec<RequestEvidence>>,
    stop: CancellationToken,
}

impl Model for RecordingModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        // 在真实生成入口读取文件，记录证据后由外层先回收再断言。
        self.requests.borrow_mut().push(RequestEvidence {
            request,
            disk: journal_evidence(&self.path, &self.secret),
        });
        let text = format!("{}已收到", self.name);
        let stop = self.stop.clone();
        Box::pin(async move {
            for event in [ModelEvent::Text(text), ModelEvent::Finished] {
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => return Err(Error::Cancelled),
                    _ = cancel.cancelled() => return Err(Error::Cancelled),
                    sent = events.send(event) => {
                        sent.map_err(|_| Error::Cancelled)?;
                    }
                }
            }
            Ok(())
        })
    }
}

fn journal_evidence(path: &Path, secret: &str) -> DiskEvidence {
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    let end = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .ok_or_else(|| "生成前没有完整检查点".to_string())?;
    let records = bytes[..=end]
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(serde_json::from_slice::<Snapshot>)
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    let first = records
        .iter()
        .find(|snapshot| {
            snapshot
                .collaboration
                .messages
                .iter()
                .any(|message| message.text == secret)
        })
        .cloned()
        .ok_or_else(|| "群消息尚未落盘".to_string())?;
    let last = records
        .into_iter()
        .last()
        .ok_or_else(|| "检查点为空".to_string())?;
    Ok((first, last))
}

#[derive(Debug)]
struct Closed {
    client: std::result::Result<(), String>,
    application: std::result::Result<(), String>,
    endpoints: usize,
}

#[derive(Default)]
struct Host {
    application: Option<Application>,
    client: Option<Client>,
    registrations: Vec<Registration>,
}

impl Host {
    async fn start(
        &mut self,
        root: &Path,
        models: &[Rc<RecordingModel>; 2],
        journal: Journal,
        snapshot: Snapshot,
    ) -> Result<Client> {
        let app = Application::new();
        self.application = Some(app.clone());
        app.start()
            .await
            .map_err(|error| Error::Protocol(error.to_string()))?;
        let tools = Tools::in_application(app.clone());
        let store = AttachmentStore::new(root.join("attachments"));
        self.registrations = tools.builtins_with_attachments(store)?;
        let mut config = AgentSettings::demo();
        config.context_limit = 1_000_000;
        let models = BTreeMap::from([
            ("a".into(), models[0].clone() as Rc<dyn Model>),
            ("b".into(), models[1].clone() as Rc<dyn Model>),
        ]);
        let client = start_in_application(
            app, config, models, tools, journal, snapshot,
        )?
        .client;
        self.client = Some(client.clone());
        Ok(client)
    }

    async fn close(&mut self) -> Closed {
        // 两级回收分别限时；第一层失败仍继续关闭应用根。
        let client = match self.client.take() {
            Some(client) => bounded_close(client.shutdown()).await,
            None => Ok(()),
        };
        self.registrations.clear();
        let (application, endpoints) = match self.application.take() {
            Some(app) => {
                let result = tokio::time::timeout(
                    Duration::from_secs(2),
                    app.shutdown(),
                )
                .await;
                let result = match result {
                    Ok(result) => result.map_err(|error| error.to_string()),
                    Err(error) => {
                        app.cancellation().cancel();
                        Err(error.to_string())
                    }
                };
                (result, app.executor().live_endpoints())
            }
            None => (Ok(()), 0),
        };
        Closed {
            client,
            application,
            endpoints,
        }
    }
}

async fn bounded_close(
    future: impl std::future::Future<Output = Result<()>>,
) -> std::result::Result<(), String> {
    tokio::time::timeout(Duration::from_secs(2), future)
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("{error:?}"))
}

struct Evidence {
    agents: [Id; 2],
    group: Id,
    message: Id,
    private_turn: Id,
    trusted_read: Id,
    delivered: Snapshot,
    removed: Snapshot,
    before_errors: Snapshot,
    after_errors: Snapshot,
    member_error: Result<Id>,
    cas_error: Result<Id>,
    settled: Snapshot,
    restored: Snapshot,
    recovered: Snapshot,
    first_close: Closed,
    counts_before_recovery: [usize; 2],
    counts_after_recovery: [usize; 2],
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4))]
    #[test]
    fn real_group_delivery_revoke_and_recover(prefix in "[a-z]{8,20}") {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(
            scenario(prefix),
        ));
    }
}

async fn scenario(prefix: String) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("collaboration.jsonl");
    let secret = format!("uniqueSECRET{prefix}");
    let attachment = format!("uniqueATTACHMENT{prefix}");
    let private = format!("uniquePRIVATE{prefix}");
    let stop = CancellationToken::new();
    let models = ["a", "b"].map(|name| {
        Rc::new(RecordingModel {
            name,
            path: path.clone(),
            secret: secret.clone(),
            requests: RefCell::new(Vec::new()),
            stop: stop.clone(),
        })
    });
    let mut host = Host::default();
    // 工作阶段十六秒，异常回收预留四秒，每个场景总计二十秒。
    let outcome = AssertUnwindSafe(tokio::time::timeout(
        Duration::from_secs(16),
        exercise(
            &mut host,
            root.path(),
            &models,
            &prefix,
            &secret,
            &attachment,
            &private,
        ),
    ))
    .catch_unwind()
    .await;
    stop.cancel();
    let final_close = host.close().await;
    // 所有行为断言均在实际关闭之后执行，异常也先取消模型并回收。
    check_closed(&final_close);
    let evidence = match outcome {
        Ok(Ok(Ok(evidence))) => evidence,
        Ok(Ok(Err(error))) => panic!("群闭环失败：{error:?}"),
        Ok(Err(error)) => panic!("群闭环超时：{error}"),
        Err(panic) => std::panic::resume_unwind(panic),
    };
    check_closed(&evidence.first_close);
    check_delivery(&evidence, &secret, &attachment);
    check_revocation(&evidence, &models, &secret, &attachment, &private);
    check_recovery(&evidence);
    // 第二次关闭后真实重新取得独占锁，并检查最终文件中的领域事实。
    let (journal, reopened) = Journal::open(&path).unwrap();
    check_persisted(&evidence.settled, &reopened);
    drop(journal);
}

#[allow(clippy::too_many_arguments)]
async fn exercise(
    host: &mut Host,
    root: &Path,
    models: &[Rc<RecordingModel>; 2],
    prefix: &str,
    secret: &str,
    attachment: &str,
    private: &str,
) -> Result<Evidence> {
    let path = root.join("collaboration.jsonl");
    let (journal, snapshot) = Journal::open(&path)?;
    let client = host.start(root, models, journal, snapshot).await?;
    let a = create_agent(&client, root, "a").await?;
    let b = create_agent(&client, root, "b").await?;
    let group = client
        .command(Command::Collaborate(Action::Create {
            name: prefix.into(),
            coordinator: a,
            members: vec![a, b],
            budget: Budget::default(),
        }))
        .await?;
    let team = format!("team{prefix}");
    client
        .command(Command::Collaborate(Action::SetMemberGroup {
            group,
            revision: 0,
            name: team.clone(),
            agents: vec![a, b, a],
        }))
        .await?;
    let message = client
        .command(Command::Collaborate(Action::Post {
            group,
            text: secret.into(),
            blocks: vec![ContentBlock::Text {
                text: attachment.into(),
            }],
            mentions: vec![
                Mention::Agent { agent: b },
                Mention::Agent { agent: b },
                Mention::MemberGroup { name: team },
            ],
            reply_to: None,
        }))
        .await?;
    let delivered = idle(&client, 2).await?;
    client
        .command(Command::Collaborate(Action::RemoveMember {
            group,
            revision: 1,
            agent: b,
        }))
        .await?;
    let removed = client.snapshot().await?;
    let trusted_read = client
        .command(Command::Collaborate(Action::Read {
            group,
            after: None,
            limit: 10,
        }))
        .await?;
    let private_turn = client
        .command(Command::SendMessage {
            agent: b,
            text: private.into(),
            blocks: Vec::new(),
        })
        .await?;
    let settled = idle(&client, 3).await?;
    let before_errors = client.snapshot().await?;
    let member_error = client
        .command(Command::Collaborate(Action::SetMemberGroup {
            group,
            revision: 2,
            name: format!("team{prefix}"),
            agents: vec![a, b],
        }))
        .await;
    let cas_error = client
        .command(Command::Collaborate(Action::RemoveMember {
            group,
            revision: 1,
            agent: b,
        }))
        .await;
    let after_errors = client.snapshot().await?;
    let first_close = host.close().await;
    let (journal, restored) = Journal::open(&path)?;
    let counts_before_recovery = request_counts(models);
    let recovered_client =
        host.start(root, models, journal, restored.clone()).await?;
    recovered_client.snapshot().await?;
    // 固定观察窗口验证恢复静默，保留相同模型实例及各自的请求记录。
    tokio::time::sleep(Duration::from_millis(200)).await;
    let recovered = recovered_client.snapshot().await?;
    let counts_after_recovery = request_counts(models);
    Ok(Evidence {
        agents: [a, b],
        group,
        message,
        private_turn,
        trusted_read,
        delivered,
        removed,
        before_errors,
        after_errors,
        member_error,
        cas_error,
        settled,
        restored,
        recovered,
        first_close,
        counts_before_recovery,
        counts_after_recovery,
    })
}

async fn create_agent(client: &Client, root: &Path, name: &str) -> Result<Id> {
    client
        .command(Command::CreateAgent {
            name: name.into(),
            role: "implementer".into(),
            model: name.into(),
            workspace: root.into(),
        })
        .await
}

async fn idle(client: &Client, turns: usize) -> Result<Snapshot> {
    let mut events = client.subscribe();
    loop {
        let snapshot = client.snapshot().await?;
        let idle = snapshot
            .agents
            .values()
            .all(|agent| agent.current.is_none() && agent.queue.is_empty());
        if idle
            && snapshot.turns.len() == turns
            && snapshot
                .turns
                .values()
                .all(|turn| turn.execution.state.terminal())
        {
            return Ok(snapshot);
        }
        match events.recv().await {
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => {
                return Err(Error::Interrupted);
            }
        }
    }
}

fn request_counts(models: &[Rc<RecordingModel>; 2]) -> [usize; 2] {
    models.each_ref().map(|model| model.requests.borrow().len())
}

fn check_closed(closed: &Closed) {
    assert!(closed.client.is_ok(), "{closed:?}");
    assert!(closed.application.is_ok(), "{closed:?}");
    assert_eq!(closed.endpoints, 0, "{closed:?}");
}

fn original(snapshot: &Snapshot, id: Id) -> &GroupMessage {
    snapshot
        .collaboration
        .messages
        .iter()
        .find(|message| message.id == id)
        .unwrap()
}

fn check_delivery(evidence: &Evidence, secret: &str, attachment: &str) {
    let snapshot = &evidence.delivered;
    assert!(snapshot.tasks.is_empty());
    assert!(snapshot.tools.is_empty());
    assert_eq!(snapshot.collaboration.groups.len(), 1);
    assert_eq!(snapshot.collaboration.messages.len(), 1);
    let message = original(snapshot, evidence.message);
    assert_eq!(message.group, evidence.group);
    assert_eq!(message.author, Principal::User);
    assert_eq!(message.text, secret);
    assert_eq!(
        message.blocks,
        vec![ContentBlock::Text {
            text: attachment.into(),
        }]
    );
    assert_eq!(message.reply_to, None);
    assert_eq!((message.root, message.hops), (message.id, 0));
    assert_eq!(message.deliveries.len(), 2);
    let group = snapshot.collaboration.group(evidence.group).unwrap();
    assert_eq!(group.revision, 1);
    assert_eq!(group.coordinator, evidence.agents[0]);
    assert_eq!(group.budget, Budget::default());
    assert!(!group.paused);
    let recipients: BTreeSet<_> = evidence.agents.into_iter().collect();
    assert_eq!(
        group
            .members
            .iter()
            .map(|member| member.agent)
            .collect::<BTreeSet<_>>(),
        recipients
    );
    assert_eq!(group.member_groups.len(), 1);
    assert_eq!(group.member_groups[0].agents.len(), 2);
    assert_eq!(
        group.member_groups[0]
            .agents
            .iter()
            .copied()
            .collect::<BTreeSet<_>>(),
        recipients
    );
    assert_eq!(
        message
            .deliveries
            .iter()
            .map(|item| item.agent)
            .collect::<BTreeSet<_>>(),
        recipients
    );
    assert_eq!(
        message
            .deliveries
            .iter()
            .map(|item| item.input)
            .collect::<BTreeSet<_>>()
            .len(),
        2
    );
    let sessions: BTreeSet<_> = evidence
        .agents
        .iter()
        .map(|agent| snapshot.agents[agent].session)
        .collect();
    assert_eq!(sessions.len(), 2);
    let mut origins = Vec::new();
    for delivery in &message.deliveries {
        let owner = &snapshot.agents[&delivery.agent];
        assert_eq!(delivery.session, owner.session);
        assert_eq!(
            owner.model,
            if owner.id == evidence.agents[0] {
                "a"
            } else {
                "b"
            }
        );
        let turn = &snapshot.turns[&delivery.input];
        assert_eq!(turn.session, owner.session);
        assert_eq!(turn.execution.id, delivery.input);
        assert_eq!(turn.execution.assigned, Some(owner.id));
        assert_eq!(turn.execution.state, TaskState::Completed);
        assert_eq!(turn.execution.attempts.len(), 1);
        let run = &snapshot.runs[&turn.execution.attempts[0]];
        assert_eq!(
            run.subject,
            ExecutionSubject::ConversationTurn(delivery.input)
        );
        assert_eq!(run.agent, owner.id);
        assert_eq!(run.requests.len(), 1);
        let DeliveryState::Inserted { ordinal } = delivery.state else {
            panic!("投递须保留插入事实：{:?}", delivery.state);
        };
        let session = &snapshot.sessions[&owner.session];
        let raw = &session.messages[ordinal];
        let expected = format!(
            "[group message={} group={} source=User]\n{}",
            evidence.message, evidence.group, secret,
        );
        assert_eq!(raw.role, "user");
        assert_eq!(raw.content, expected);
        assert_eq!(raw.blocks, message.blocks);
        assert_eq!(raw.run, Some(run.id));
        assert_eq!(turn.execution.title, expected);
        assert_eq!(turn.execution.blocks, message.blocks);
        assert_eq!(
            session
                .messages
                .iter()
                .filter(|item| item.content.contains(secret))
                .count(),
            1
        );
        assert_eq!(occurrences(&session.messages, attachment), 1);
        origins.push(Origin {
            session: owner.session,
            ordinal,
            group: evidence.group,
            message: evidence.message,
        });
    }
    origins.sort_by_key(|origin| (origin.session, origin.ordinal));
    let mut actual = snapshot.collaboration.origins.clone();
    actual.sort_by_key(|origin| (origin.session, origin.ordinal));
    assert_eq!(actual, origins);
    assert_eq!(
        snapshot
            .collaboration
            .messages(evidence.group, &Principal::User, None, 10,)
            .unwrap(),
        vec![message.clone()]
    );
}

fn occurrences(value: &impl serde::Serialize, needle: &str) -> usize {
    serde_json::to_string(value)
        .unwrap()
        .matches(needle)
        .count()
}

fn check_revocation(
    evidence: &Evidence,
    models: &[Rc<RecordingModel>; 2],
    secret: &str,
    attachment: &str,
    private: &str,
) {
    assert_eq!(request_counts(models), [1, 2]);
    for model in models {
        let requests = model.requests.borrow();
        let first = &requests[0];
        assert_eq!(occurrences(&first.request.messages, secret), 1);
        assert_eq!(occurrences(&first.request.messages, attachment), 1);
        let (initial, last) = first.disk.as_ref().unwrap();
        check_disk(initial, last, evidence, secret, attachment);
    }
    let requests = models[1].requests.borrow();
    let private_request = &requests[1].request;
    assert_eq!(occurrences(private_request, secret), 0);
    assert_eq!(occurrences(private_request, attachment), 0);
    assert_eq!(occurrences(&private_request.messages, private), 1);
    let b = evidence.agents[1];
    let turn = &evidence.settled.turns[&evidence.private_turn];
    assert_eq!(turn.execution.assigned, Some(b));
    assert_eq!(turn.execution.state, TaskState::Completed);
    assert_eq!(turn.execution.attempts.len(), 1);
    let run = turn.execution.attempts[0];
    assert_eq!(
        evidence.settled.runs[&run].subject,
        ExecutionSubject::ConversationTurn(evidence.private_turn)
    );
    // 这里仅验证领域读取资格；真实模型工具鉴权由独立用例承担。
    assert_eq!(
        evidence.removed.collaboration.messages(
            evidence.group,
            &Principal::Agent { agent: b, run },
            None,
            10,
        ),
        Err(Failure::PermissionDenied {
            group: evidence.group
        })
    );
    // 可信用户具有本组管理读取权限，成员撤权后仍可读取完整原文。
    let trusted = evidence
        .settled
        .collaboration
        .messages(evidence.group, &Principal::User, None, 10)
        .unwrap();
    assert_eq!(evidence.trusted_read, evidence.group);
    assert_eq!(trusted.len(), 1);
    assert_eq!(
        serde_json::to_value(&trusted[0]).unwrap(),
        serde_json::to_value(original(&evidence.settled, evidence.message,))
            .unwrap()
    );
    check_removed_history(evidence);
    assert_eq!(
        evidence.member_error,
        Err(Error::Collaboration(Failure::UnknownMember { agent: b },))
    );
    assert_eq!(
        evidence.cas_error,
        Err(Error::Collaboration(Failure::Conflict {
            expected: 1,
            actual: 2
        },))
    );
    let mut before = evidence.before_errors.clone();
    let mut after = evidence.after_errors.clone();
    before.components.clear();
    after.components.clear();
    assert_eq!(
        serde_json::to_value(before).unwrap(),
        serde_json::to_value(after).unwrap()
    );
}

fn check_disk(
    initial: &Snapshot,
    last: &Snapshot,
    evidence: &Evidence,
    secret: &str,
    attachment: &str,
) {
    for snapshot in [initial, last] {
        assert_eq!(snapshot.collaboration.messages.len(), 1);
        let message = original(snapshot, evidence.message);
        assert_eq!(message.text, secret);
        assert_eq!(
            message.blocks,
            vec![ContentBlock::Text {
                text: attachment.into(),
            }]
        );
        assert_eq!(message.deliveries.len(), 2);
        let expected = original(&evidence.delivered, evidence.message);
        assert_eq!(
            message
                .deliveries
                .iter()
                .map(|item| (item.agent, item.session, item.input))
                .collect::<BTreeSet<_>>(),
            expected
                .deliveries
                .iter()
                .map(|item| (item.agent, item.session, item.input))
                .collect::<BTreeSet<_>>()
        );
        for delivery in &message.deliveries {
            let later = expected
                .deliveries
                .iter()
                .find(|item| item.agent == delivery.agent)
                .unwrap();
            assert_eq!(
                (delivery.session, delivery.input),
                (later.session, later.input)
            );
        }
    }
    // 首个包含原文的检查点同时具备全部初始投递。
    assert!(
        original(initial, evidence.message)
            .deliveries
            .iter()
            .all(|delivery| delivery.state == DeliveryState::Queued)
    );
}

fn check_removed_history(evidence: &Evidence) {
    let b = evidence.agents[1];
    let original = original(&evidence.delivered, evidence.message);
    for snapshot in [&evidence.removed, &evidence.settled] {
        assert_eq!(snapshot.collaboration.messages.len(), 1);
        let group = snapshot.collaboration.group(evidence.group).unwrap();
        assert_eq!(group.revision, 2);
        assert_eq!(group.members.len(), 1);
        assert_eq!(group.members[0].agent, evidence.agents[0]);
        assert_eq!(group.member_groups[0].agents, vec![evidence.agents[0]]);
        let mut expected = original.clone();
        for delivery in &mut expected.deliveries {
            if delivery.agent == b {
                delivery.state = DeliveryState::Blocked {
                    reason: DeliveryBlock::Removed,
                };
            }
        }
        assert_eq!(
            serde_json::to_value(&snapshot.collaboration.messages[0]).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
        assert_eq!(
            snapshot.collaboration.origins,
            evidence.delivered.collaboration.origins
        );
        for agent in evidence.agents {
            let session = evidence.delivered.agents[&agent].session;
            let old = &evidence.delivered.sessions[&session].messages;
            let current = &snapshot.sessions[&session].messages;
            assert_eq!(
                serde_json::to_value(&current[..old.len()]).unwrap(),
                serde_json::to_value(old).unwrap()
            );
        }
    }
}

fn check_persisted(expected: &Snapshot, actual: &Snapshot) {
    assert_eq!(
        serde_json::to_value(&expected.collaboration).unwrap(),
        serde_json::to_value(&actual.collaboration).unwrap()
    );
    assert_eq!(expected.sessions.len(), actual.sessions.len());
    for (id, session) in &expected.sessions {
        assert_eq!(
            serde_json::to_value(&session.messages).unwrap(),
            serde_json::to_value(&actual.sessions[id].messages).unwrap()
        );
    }
}

fn check_recovery(evidence: &Evidence) {
    assert_eq!(evidence.counts_before_recovery, [1, 2]);
    assert_eq!(
        evidence.counts_after_recovery,
        evidence.counts_before_recovery
    );
    let encoded = serde_json::to_value(&evidence.settled).unwrap();
    let roundtrip: Snapshot = serde_json::from_value(encoded.clone()).unwrap();
    assert_eq!(serde_json::to_value(roundtrip).unwrap(), encoded);
    check_persisted(&evidence.settled, &evidence.restored);
    check_persisted(&evidence.settled, &evidence.recovered);
    assert_eq!(
        evidence
            .recovered
            .collaboration
            .messages(evidence.group, &Principal::User, None, 10,)
            .unwrap(),
        evidence
            .settled
            .collaboration
            .messages(evidence.group, &Principal::User, None, 10,)
            .unwrap()
    );
    assert!(
        evidence
            .recovered
            .agents
            .values()
            .all(|agent| { agent.current.is_none() && agent.queue.is_empty() })
    );
}
