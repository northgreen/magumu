//! 有界概览经公开 Client、真实 core 与内存 Journal 的行为回归。
use composition_compat::{ComponentValue, PortableValue};
use magumu_run_controller::*;
use magumu_session_api::RuntimeOverview;
use proptest::prelude::*;
use std::{collections::BTreeMap, path::Path, rc::Rc};

fn start_client(
    application: &Application,
    config: AgentSettings,
    snapshot: Snapshot,
) -> magumu_session_api::Client {
    start_in_application(
        application.clone(),
        config,
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        Tools::in_application(application.clone()),
        Journal::memory(),
        snapshot,
    )
    .unwrap()
    .client
}

fn execution(id: Id, attempts: Vec<Id>) -> Execution {
    Execution {
        id,
        blocks: vec![],
        title: String::new(),
        assigned: Some(1),
        state: TaskState::Completed,
        revision: 1,
        lease: 1,
        attempts,
        result: None,
        error: None,
        authority: None,
        ceiling: None,
        handoff_ceilings: BTreeMap::new(),
    }
}

fn completed_run(
    id: Id,
    task: Id,
    subject: ExecutionSubject,
    text: String,
) -> Run {
    Run {
        id,
        agent: 1,
        task,
        subject,
        lease: 1,
        state: RunState::Completed,
        prompt: String::new(),
        tools: vec![],
        text,
        error: None,
        steps: 1,
        input_tokens: 0,
        output_tokens: 0,
        requests: vec![],
    }
}

fn fixture(
    directory: &Path,
    role: &str,
    message: String,
    completed_text: String,
) -> Snapshot {
    let mut snapshot = Snapshot {
        sequence: 41,
        next_id: 1000,
        ..Default::default()
    };
    snapshot.agents.insert(
        1,
        Agent {
            backend: None,
            id: 1,
            name: "overview".into(),
            role: role.into(),
            model: "demo".into(),
            workspace: directory.into(),
            session: 2,
            current: None,
            queue: vec![],
            revision: 1,
            enabled: false,
        },
    );
    snapshot.sessions.insert(
        2,
        Session {
            recovery: Default::default(),
            id: 2,
            messages: vec![Message {
                blocks: vec![],
                replay: None,
                recorded_at_ms: None,
                run: None,
                finish: None,
                role: "user".into(),
                content: message,
                calls: vec![],
                call_id: None,
            }],
            summaries: vec![],
            context_tokens: 0,
            context_revision: 1,
        },
    );
    snapshot.sessions.insert(
        9,
        Session {
            recovery: Default::default(),
            id: 9,
            messages: vec![],
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
        },
    );
    for (id, attempts) in [(3, vec![4]), (10, vec![])] {
        snapshot.tasks.insert(
            id,
            Task {
                budget: Default::default(),
                usage: Default::default(),
                completion: None,
                execution: execution(id, attempts),
                acceptance: String::new(),
                parent: None,
                dependencies: vec![],
            },
        );
    }
    snapshot.turns.insert(
        5,
        ConversationTurn {
            execution: execution(5, vec![6]),
            session: 2,
        },
    );
    snapshot.runs.insert(
        4,
        completed_run(4, 3, ExecutionSubject::Task(3), completed_text),
    );
    snapshot.runs.insert(
        6,
        completed_run(
            6,
            5,
            ExecutionSubject::ConversationTurn(5),
            String::new(),
        ),
    );
    snapshot.run_sessions.extend([(4, 2), (6, 2)]);
    for id in 20..23 {
        snapshot.interactions.insert(
            id,
            Interaction {
                id,
                agent: 1,
                task: 3,
                run: 4,
                lease: 1,
                kind: InteractionKind::Question {
                    question: String::new(),
                    options: vec![],
                },
                answer: Some(String::new()),
                expired: true,
            },
        );
    }
    for id in 30..34 {
        snapshot.mail.push(Mail {
            delivery: MailDelivery::Historical,
            id,
            from: 1,
            to: 1,
            task: Some(3),
            reply_to: None,
            text: String::new(),
        });
    }
    for id in 0..5 {
        snapshot.tools.push(ToolExecution {
            tool_session: None,
            tool_generation: 0,
            approval: None,
            id: format!("archived-{id}"),
            run: 4,
            agent: 1,
            name: "archived".into(),
            arguments: serde_json::Value::Null,
            state: "completed".into(),
            output: Some(serde_json::Value::Null),
            error: None,
            progress: String::new(),
            started_ms: 0,
            finished_ms: Some(1),
        });
    }
    snapshot.notices = vec![String::new(); 6];
    snapshot
}

fn expected(sequence: u64) -> RuntimeOverview {
    RuntimeOverview {
        sequence,
        next_id: 1000,
        agents: 1,
        sessions: 2,
        tasks: 2,
        turns: 1,
        runs: 2,
        interactions: 3,
        mail: 4,
        tools: 5,
        notices: 6,
        active_runs: 0,
    }
}

fn assert_bounded(overview: RuntimeOverview) {
    fn assert_portable<T: PortableValue>() {}
    assert_portable::<RuntimeOverview>();
    let bytes = serde_json::to_vec(&overview).unwrap();
    assert!(bytes.len() <= 1024, "概览编码超出标量上限");
    assert_eq!(
        RuntimeOverview::from_value(overview.into_value().unwrap()).unwrap(),
        overview,
    );
    let fields = serde_json::to_value(overview).unwrap();
    let fields = fields.as_object().unwrap();
    assert_eq!(fields.len(), 12);
    assert!(fields.values().all(serde_json::Value::is_u64));
}

#[tokio::test]
async fn oversized_message_and_completed_run_keep_overview_bounded() {
    tokio::task::LocalSet::new()
        .run_until(async {
            // 固定正文仅复现原 PayloadTooLarge：单消息与完成 Run 各 20 MiB。
            for workers in [0, 1] {
                let directory = tempfile::tempdir().unwrap();
                let application = Application::new();
                application.start().await.unwrap();
                if workers > 0 {
                    application
                        .configure_execution(
                            composition_host::ExecutionSettings {
                                workers,
                                ..Default::default()
                            },
                        )
                        .await
                        .unwrap();
                }
                let config = AgentSettings::demo();
                let snapshot = fixture(
                    directory.path(),
                    &config.roles[0].name,
                    "m".repeat(20 * 1024 * 1024),
                    "r".repeat(20 * 1024 * 1024),
                );
                let client = start_client(&application, config, snapshot);
                let mut events = client.subscribe();
                client.wait_ready().await.unwrap();

                // 公开 Client 只读取标量；测试全过程保持默认计算载荷限制。
                let overview = client.overview().await.unwrap();
                let mut waterline = 41;
                while let Ok(event) = events.try_recv() {
                    waterline = event.sequence;
                }
                // 初始化可在订阅建立前推进水位；概览直接读取单写者当前值。
                assert!(overview.sequence >= waterline);
                assert_eq!(overview, expected(overview.sequence));
                assert_bounded(overview);
                let size = serde_json::to_vec(&overview).unwrap().len();
                for _ in 0..4 {
                    assert_eq!(client.overview().await.unwrap(), overview);
                }

                client
                    .command(Command::SetSupervisor {
                        agent: 1,
                        enabled: true,
                    })
                    .await
                    .unwrap();
                let after = client.overview().await.unwrap();
                // 概览读取与事件交付分别完成，等待命令对应水位实际到达。
                tokio::time::timeout(
                    std::time::Duration::from_secs(3),
                    async {
                        while waterline < after.sequence {
                            waterline = events.recv().await.unwrap().sequence;
                        }
                    },
                )
                .await
                .unwrap();
                assert!(after.sequence > overview.sequence);
                assert_eq!(after, expected(waterline));
                assert_bounded(after);
                assert!(serde_json::to_vec(&after).unwrap().len() <= size + 20);

                client.shutdown().await.unwrap();
                assert!(matches!(
                    client.overview().await,
                    Err(Error::Interrupted)
                ));
                assert!(
                    application.status().await.unwrap().fibers.iter().all(
                        |fiber| fiber.name != "coordinator.snapshot.reader",
                    )
                );
                application.shutdown().await.unwrap();
                assert_eq!(application.executor().live_endpoints(), 0);
            }
        })
        .await;
}

#[tokio::test]
async fn overview_preserves_caller_and_rebinds_the_shared_reader() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            application.start().await.unwrap();
            let client = start_client(
                &application,
                AgentSettings::demo(),
                Snapshot::default(),
            );
            client.wait_ready().await.unwrap();
            let caller = application
                .scope_root("managed-overview-caller", vec![])
                .await
                .unwrap();
            composition_compat::in_context(caller.context(), client.overview())
                .await
                .unwrap();
            assert!(
                application
                    .status()
                    .await
                    .unwrap()
                    .fibers
                    .iter()
                    .all(|fiber| fiber.name != "coordinator.snapshot.reader",)
            );
            caller.close().await.unwrap();

            let before = client.overview().await.unwrap();
            let reader = reader_id(&application).await;
            let engine = application
                .provider("agent.coordinator_engine/v6")
                .await
                .unwrap();
            for _ in 0..4 {
                assert_eq!(client.clone().overview().await.unwrap(), before);
                assert_eq!(reader_id(&application).await, reader);
            }
            application.recover_authority("coordinator").await.unwrap();
            assert_eq!(client.overview().await.unwrap(), before);
            assert_ne!(reader_id(&application).await, reader);
            assert!(application.status().await.unwrap().get(reader).is_none());
            assert_eq!(
                application
                    .provider("agent.coordinator_engine/v6")
                    .await
                    .unwrap(),
                engine
            );

            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
            assert!(matches!(
                client.overview().await,
                Err(Error::Interrupted | Error::Protocol(_)),
            ));
        })
        .await;
}

async fn reader_id(application: &Application) -> composition_core::FiberId {
    let status = application.status().await.unwrap();
    let readers: Vec<_> = status
        .fibers
        .iter()
        .filter(|fiber| fiber.name == "coordinator.snapshot.reader")
        .collect();
    assert_eq!(readers.len(), 1);
    readers[0].id
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]
    #[test]
    fn generated_bodies_leave_counts_and_encoding_unchanged(
        message in ".{0,256}",
        completed_text in ".{0,256}",
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let application = Application::new();
            let config = AgentSettings::demo();
            let snapshot = fixture(
                directory.path(), &config.roles[0].name,
                message, completed_text,
            );
            let client = start_client(&application, config, snapshot);
            let overview = client.overview().await.unwrap();
            assert_eq!(overview, expected(overview.sequence));
            assert_bounded(overview);
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        }));
    }

    #[test]
    fn all_scalar_values_keep_a_fixed_encoding_upper_bound(
        fields in any::<[u64; 12]>(),
    ) {
        assert_bounded(RuntimeOverview {
            sequence: fields[0], next_id: fields[1],
            agents: fields[2], sessions: fields[3], tasks: fields[4],
            turns: fields[5], runs: fields[6], interactions: fields[7],
            mail: fields[8], tools: fields[9], notices: fields[10],
            active_runs: fields[11],
        });
    }
}
