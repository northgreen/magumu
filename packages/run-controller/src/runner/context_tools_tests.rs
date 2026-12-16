use super::*;
use magumu_session_api::components::context_tools::{
    ContextToolsClient, INTERFACE,
};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, time::Duration};

#[tokio::test]
async fn cold_context_selectors_promote_only_after_successful_expand() {
    tokio::task::LocalSet::new()
        .run_until(check_cold_selectors(false))
        .await;
}

#[tokio::test]
async fn cold_knowledge_expand_confirms_selected_protection() {
    tokio::task::LocalSet::new()
        .run_until(check_cold_selectors(true))
        .await;
}

async fn check_cold_selectors(with_knowledge: bool) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("context.jsonl");
    let (mut journal, mut snapshot) = Journal::open(&path).unwrap();
    let mut settings = AgentSettings::demo();
    settings.roles[1].tools = vec!["ctx_search".into(), "ctx_expand".into()];
    snapshot.next_id = 20;
    snapshot.agents.insert(
        1,
        Agent {
            id: 1,
            backend: None,
            name: "reader".into(),
            role: settings.roles[1].name.clone(),
            model: "demo".into(),
            workspace: root.path().into(),
            session: 2,
            current: None,
            queue: vec![],
            revision: 0,
            enabled: true,
        },
    );
    let mut readable = Message::text("user", "retained 🙂 original");
    readable.run = Some(11);
    let unrelated = Message::text("user", "retained private original");
    let archive = vec![readable, unrelated];
    for (id, messages) in [(2, vec![]), (7, archive.clone()), (8, vec![])] {
        snapshot.sessions.insert(
            id,
            Session {
                id,
                messages,
                summaries: vec![],
                context_tokens: 0,
                context_revision: 0,
                recovery: RecoveryState {
                    project: ProjectIdentity {
                        id: "cold-context-test".into(),
                    },
                    ..Default::default()
                },
            },
        );
    }
    snapshot.runs.insert(
        11,
        Run {
            id: 11,
            agent: 1,
            task: 12,
            subject: ExecutionSubject::Task(12),
            lease: 1,
            state: RunState::Completed,
            prompt: String::new(),
            tools: vec![],
            text: String::new(),
            error: None,
            steps: 1,
            input_tokens: 0,
            output_tokens: 0,
            requests: vec![],
        },
    );
    crate::journal::register_appended_sources(&mut snapshot).unwrap();
    let recovery = &mut snapshot.sessions.get_mut(&7).unwrap().recovery;
    let sources: Vec<_> = recovery
        .sources
        .iter()
        .map(|s| s.reference.clone())
        .collect();
    for (index, source) in sources.iter().enumerate() {
        recovery
            .operations
            .push(magumu_session_api::ProjectionOperation {
                id: (index + 1) as u64,
                source: source.clone(),
                requested_revision: 0,
                status: magumu_session_api::ProjectionStatus::Applied {
                    revision: 1,
                },
            });
    }
    recovery.next_operation = 2;
    let message = sources[0].message;
    let knowledge = with_knowledge.then(|| {
        let runtime = crate::knowledge::KnowledgeRuntime::open(
            &root.path().join("knowledge.sqlite"),
            magumu_knowledge::ProjectIdentity {
                repository: "cold-context-test".into(),
                scope: "repository".into(),
            },
        )
        .unwrap();
        snapshot.agents.get_mut(&1).unwrap().session = 7;
        runtime.ingest(&snapshot).unwrap();
        snapshot.agents.get_mut(&1).unwrap().session = 2;
        runtime
    });
    journal.append(&snapshot).unwrap();
    drop(journal);

    let (journal, snapshot) = Journal::open_referenced(&path).unwrap();
    assert!(journal.retained_sessions().contains(&7));
    let model = ScriptedModel(RefCell::new(
        [
            Ok(vec![
                ModelEvent::Call(ToolCall {
                    id: "cold-search".into(),
                    name: "ctx_search".into(),
                    arguments: json!({"session": 7, "query": "retained"}),
                }),
                ModelEvent::Finished,
            ]),
            Ok(vec![ModelEvent::Finished]),
        ]
        .into(),
    ));
    let models =
        BTreeMap::from([("demo".into(), Rc::new(model) as Rc<dyn Model>)]);
    let application = Application::new();
    application.start().await.unwrap();
    let tools = Tools::in_application(application.clone());
    let StartedSession { client, runtime } =
        if let Some(knowledge) = &knowledge {
            crate::coordinator::start_with_knowledge(
                application.clone(),
                settings,
                models,
                tools,
                journal,
                snapshot,
                knowledge.clone(),
            )
        } else {
            crate::coordinator::start_in_application(
                application.clone(),
                settings,
                models,
                tools,
                journal,
                snapshot,
            )
        }
        .unwrap();
    let turn = client
        .command(Command::SendMessage {
            agent: 1,
            text: "Find retained originals".into(),
            blocks: vec![],
        })
        .await
        .unwrap();
    let capture =
        || runtime.capture_snapshot(crate::coordinator::Input::Snapshot);
    let observed = tokio::time::timeout(Duration::from_secs(10), async {
        let mut events = client.subscribe();
        loop {
            let state = capture().await.unwrap();
            if state.turns[&turn].execution.state.terminal() {
                break state;
            }
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert!(!observed.sessions.contains_key(&7));
    let search = observed
        .tools
        .iter()
        .find(|t| t.id == "cold-search")
        .unwrap();
    assert_eq!(search.error, None);
    let hits = search.output.as_ref().unwrap()["hits"].as_array().unwrap();
    if !with_knowledge {
        assert_eq!(hits.len(), 1);
    }
    assert!(
        hits.iter()
            .any(|hit| hit["preview"] == "retained 🙂 original")
    );

    let app = runtime.application();
    let scope = app
        .scope_root("cold-context.test", vec![INTERFACE.into()])
        .await
        .unwrap();
    let ui = ContextToolsClient::new(
        scope.require(INTERFACE).await.unwrap(),
        scope.context(),
    )
    .unwrap();
    let expand = async |args| {
        ui.execute(
            1,
            "expand".into(),
            composition_compat::Data::from_json(args).unwrap(),
        )
        .await
        .unwrap()
    };
    if let Some(knowledge) = knowledge {
        let source = knowledge.source(&sources[0]).unwrap();
        let later = knowledge.source(&sources[1]).unwrap();
        let invalid = expand(json!({
            "source": source, "part": "content", "offset": 99
        }))
        .await;
        assert!(matches!(invalid, Err(Error::InvalidArguments(_))));
        assert!(!capture().await.unwrap().sessions.contains_key(&7));
        let page = expand(json!({
            "source": source, "part": "content", "message_limit": 2,
            "offset": 9, "limit": 1
        }))
        .await
        .unwrap()
        .into_json()
        .unwrap();
        assert_eq!(page["pages"][0]["text"], "🙂");
        assert_eq!(page["next_source"], json!(source));
        knowledge.forget_source(&later).unwrap();
        let deleted =
            expand(json!({"source": source, "message_limit": 2, "limit": 1}))
                .await;
        assert!(matches!(
            deleted,
            Err(Error::Knowledge(magumu_knowledge::Error::DeletedSource))
        ));
    } else {
        let denied = expand(json!({"session": 7, "message": message, "message_limit": 2, "limit": 1})).await;
        assert!(matches!(denied, Err(Error::PermissionDenied(_))));
        assert!(!capture().await.unwrap().sessions.contains_key(&7));
        let invalid = expand(json!({"session": 7, "message": message, "part": "content", "offset": 99})).await;
        assert!(invalid.is_err());
        assert!(!capture().await.unwrap().sessions.contains_key(&7));
        assert!(
            Journal::read_latest(&path).unwrap().sessions[&7]
                .recovery
                .restored
                .is_empty()
        );

        let page = expand(json!({"session": 7, "message": message, "part": "content", "offset": 9, "limit": 1})).await.unwrap().into_json().unwrap();
        assert_eq!(page["page"]["Ok"]["pages"][0]["text"], "🙂");
    }
    let observed = capture().await.unwrap();
    assert_eq!(observed.sessions[&7].recovery.restored, vec![message]);
    assert!(!observed.sessions.contains_key(&8));
    let durable = Journal::read_latest(&path).unwrap();
    assert_eq!(durable.sessions[&7].messages, archive);
    assert_eq!(durable.sessions[&7].recovery.restored, vec![message]);
    assert_eq!(
        durable.sessions[&7].recovery.operations[0].source,
        sources[1]
    );
    assert!(durable.sessions.contains_key(&8));
    scope.close().await.unwrap();
    client.shutdown().await.unwrap();
    application.shutdown().await.unwrap();
}
