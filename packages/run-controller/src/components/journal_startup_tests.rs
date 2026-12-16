use super::*;
use std::path::Path;
use std::time::Duration;

type ObservedWrite = (Option<BTreeMap<String, usize>>, BTreeMap<Id, usize>);

#[tokio::test]
async fn first_checkpoint_uses_only_confirmed_recovery_prefixes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            verify_first_checkpoint(true).await;
            verify_first_checkpoint(false).await;
        })
        .await;
}

async fn verify_first_checkpoint(recovered: bool) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("startup.jsonl");
    let config = AgentSettings::demo();
    let original = "原".repeat(256 * 1024);
    seed(&path, &config, &original, recovered);

    let app = Application::new();
    app.start().await.unwrap();
    let first = Rc::new(RefCell::new(None));
    observe_writes(&app, first.clone()).await;
    let tools = Tools::in_application(app.clone());
    let models =
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]);
    let (runtime, expected) = if recovered {
        let (started, hold) = start_recovered_for_initialization(
            app.clone(),
            config,
            models,
            tools,
            JournalStartup::open_referenced(&path).unwrap(),
            None,
        )
        .unwrap();
        tokio::time::timeout(Duration::from_secs(10), hold.release())
            .await
            .unwrap()
            .unwrap();
        (started.runtime, original)
    } else {
        let (journal, mut supplied) = Journal::open(&path).unwrap();
        let replacement = "different caller body".to_owned();
        supplied.sessions.get_mut(&4).unwrap().messages[0].content =
            replacement.clone();
        let started = start_in_application(
            app.clone(),
            config,
            models,
            tools,
            journal,
            supplied,
        )
        .unwrap();
        (started.runtime, replacement)
    };
    tokio::time::timeout(Duration::from_secs(10), runtime.durable_snapshot())
        .await
        .unwrap()
        .unwrap();
    let (bases, counts) = first.borrow_mut().take().unwrap();
    let durable = Journal::read_latest(&path).unwrap();
    assert_eq!(durable.sessions[&4].messages[0].content, expected);
    assert_eq!(durable.sessions[&5].messages[0].content, "retained");
    if recovered {
        assert_eq!(bases, Some(BTreeMap::from([("4".into(), 1)])));
        assert_eq!(counts, BTreeMap::from([(4, 0)]));
        assert_eq!(durable.sessions[&4].recovery.sources.len(), 1);
    } else {
        assert_eq!(bases, None);
        assert_eq!(counts, BTreeMap::from([(4, 1), (5, 1)]));
    }
    app.shutdown().await.unwrap();
}

fn seed(path: &Path, config: &AgentSettings, body: &str, indexed: bool) {
    let (mut journal, mut snapshot) = Journal::open(path).unwrap();
    snapshot.next_id = 6;
    snapshot.agents.insert(
        1,
        Agent {
            backend: None,
            id: 1,
            name: "disabled".into(),
            role: config.roles[0].name.clone(),
            model: "demo".into(),
            workspace: path.parent().unwrap().to_path_buf(),
            session: 4,
            current: None,
            queue: vec![],
            revision: 0,
            enabled: false,
        },
    );
    for (id, content) in [(4, body), (5, "retained")] {
        let mut recovery = RecoveryState::default();
        if indexed {
            recovery.project.id = "startup-checkpoint".into();
        }
        snapshot.sessions.insert(
            id,
            Session {
                id,
                messages: vec![Message::text("user", content)],
                summaries: vec![],
                context_tokens: 0,
                context_revision: 0,
                recovery,
            },
        );
    }
    crate::journal::register_appended_sources(&mut snapshot).unwrap();
    journal.append(&snapshot).unwrap();
}

async fn observe_writes(
    application: &Application,
    first: Rc<RefCell<Option<ObservedWrite>>>,
) {
    let app = application.clone();
    application
        .provide(contract(), move |owner, executor| {
            let (app, first) = (app.clone(), first.clone());
            Box::pin(async move {
                composition_compat::Object::export(
                    &executor,
                    owner,
                    contract(),
                    move |_, _, mut args| {
                        let (app, first) = (app.clone(), first.clone());
                        Box::pin(async move {
                            let snapshot =
                                Snapshot::from_value(args.remove(0))?;
                            let bases =
                                Option::<BTreeMap<String, usize>>::from_value(
                                    args.remove(0),
                                )?;
                            first.borrow_mut().get_or_insert_with(|| {
                                let counts = snapshot
                                    .sessions
                                    .iter()
                                    .map(|(&id, session)| {
                                        (id, session.messages.len())
                                    })
                                    .collect();
                                (bases.clone(), counts)
                            });
                            let scope = app
                                .scope(
                                    "startup-checkpoint.storage",
                                    vec![STORAGE.into()],
                                )
                                .await?;
                            let result = append_storage(
                                &scope.context(),
                                snapshot,
                                bases,
                            )
                            .await;
                            scope.close().await?;
                            Ok(composition_compat::Effect::read(
                                result.into_value()?,
                            ))
                        })
                    },
                )
            })
        })
        .await
        .unwrap();
}
