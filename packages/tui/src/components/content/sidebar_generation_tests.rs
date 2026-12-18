//! 增量全局代次与目录语义代次碰撞时，受管Prepare仍提交真实变化。
use super::*;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4))]
    #[test]
    fn managed_sidebar_survives_incremental_generation_collision(
        id in 1u64..100_000, name in "[a-z]{1,10}",
    ) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap().block_on(
                tokio::task::LocalSet::new().run_until(verify(id, name))
            );
    }
}

async fn verify(id: Id, name: String) {
    let application = Application::new();
    let magumu_run_controller::StartedSession {
        client,
        runtime: _runtime,
    } = start_in_application(
        application.clone(),
        magumu_run_controller::AgentSettings::demo(),
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        Tools::in_application(application.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
    let mut snapshot = client.snapshot().await.unwrap();
    snapshot.agents.insert(
        id,
        Agent {
            id,
            name: name.clone(),
            role: String::new(),
            model: String::new(),
            workspace: std::env::temp_dir(),
            session: id,
            current: Some(id),
            queue: vec![],
            revision: 0,
            enabled: true,
            backend: None,
        },
    );
    snapshot.runs.insert(
        id,
        Run {
            id,
            agent: id,
            task: id,
            subject: ExecutionSubject::Task(id),
            lease: 1,
            state: RunState::Generating,
            prompt: String::new(),
            tools: vec![],
            text: String::new(),
            error: None,
            steps: 0,
            input_tokens: 0,
            output_tokens: 0,
            requests: vec![],
        },
    );
    let state = Rc::new(RefCell::new(Ui::new(snapshot)));
    let root = application
        .scope_root("sidebar-generation", vec![])
        .await
        .unwrap();
    let (changes, _) = watch::channel(0);
    let service = Rc::new(FairProjection {
        state: state.clone(),
        changes: changes.clone(),
        calls: Default::default(),
        invalidate_body: std::cell::Cell::new(false),
    });
    for kind in KINDS {
        let published = service.clone();
        let descriptor = contract(*kind);
        application
            .provide(descriptor.clone(), move |owner, executor| {
                let published = published.clone();
                let interface = descriptor.interface.clone();
                Box::pin(async move {
                    published.export_owned(
                        &executor,
                        owner.core_owner(),
                        interface,
                    )
                })
            })
            .await
            .unwrap();
    }
    prepare(&application, &root.context(), &state, &changes, 120, 40)
        .await
        .unwrap();
    let sidebar = state
        .borrow()
        .desktop
        .buffers()
        .find(|buffer| buffer.content.kind == BufferKind::Agents)
        .unwrap()
        .id;
    assert!(
        state
            .borrow()
            .desktop
            .buffer(sidebar)
            .unwrap()
            .content
            .items[0]
            .text
            .contains("RUN")
    );
    for finished in [false, true] {
        let revision = state.borrow().desktop.buffer(sidebar).unwrap().revision;
        let stamp = state.borrow().projection_cache[&sidebar].0;
        // 两个计数可自然取相同值；显式固定碰撞使回归确定可重现。
        state.borrow_mut().content_generation = stamp;
        service.calls.borrow_mut().clear();
        {
            let mut ui = state.borrow_mut();
            let sequence = ui.snapshot.sequence + 1;
            super::super::super::stream_events::apply(
                &mut ui,
                vec![Event {
                    sequence,
                    kind: EventKind::TextDelta {
                        run: id,
                        text: name.clone(),
                    },
                }],
            )
            .unwrap();
        }
        assert_eq!(state.borrow().projection_cache[&sidebar].0, stamp);
        assert_eq!(
            state.borrow().desktop.buffer(sidebar).unwrap().revision,
            revision
        );
        {
            let mut ui = state.borrow_mut();
            let mut snapshot = ui.snapshot.clone();
            if finished {
                snapshot.agents.get_mut(&id).unwrap().current = None;
                snapshot.runs.get_mut(&id).unwrap().state = RunState::Completed;
            } else {
                snapshot.agents.get_mut(&id).unwrap().name = format!("{name}x");
            }
            ui.update(snapshot);
        }
        prepare(&application, &root.context(), &state, &changes, 120, 40)
            .await
            .unwrap();
        assert!(service.calls.borrow().contains(&BufferKind::Agents));
        {
            let ui = state.borrow();
            let buffer = ui.desktop.buffer(sidebar).unwrap();
            assert!(buffer.revision > revision);
            assert!(buffer.content.items[0].text.contains(&format!("{name}x")));
            let rows = crate::render::document_lines(&buffer.content, 0);
            let first = &rows[buffer.content.lines.len()];
            assert_eq!(first.spans[0].content, "│ ");
            let theme = crate::render::theme(&ui);
            let status = if finished {
                "diagnostic.success"
            } else {
                "diagnostic.warning"
            };
            assert_eq!(
                first.spans[0].style.resolve(&theme).fg,
                theme.style(status).fg,
            );
            assert_eq!(
                first.style.resolve(&theme).bg,
                theme.style("sidebar.selected").bg,
            );
            if finished {
                assert!(buffer.content.items[0].text.contains("IDLE"));
            }
        }
        service.calls.borrow_mut().clear();
        let revision = state.borrow().desktop.buffer(sidebar).unwrap().revision;
        {
            let mut ui = state.borrow_mut();
            let sequence = ui.snapshot.sequence + 1;
            super::super::super::stream_events::apply(
                &mut ui,
                vec![Event {
                    sequence,
                    kind: EventKind::TextDelta {
                        run: id,
                        text: name.clone(),
                    },
                }],
            )
            .unwrap();
        }
        prepare(&application, &root.context(), &state, &changes, 120, 40)
            .await
            .unwrap();
        assert!(!service.calls.borrow().contains(&BufferKind::Agents));
        assert_eq!(
            state.borrow().desktop.buffer(sidebar).unwrap().revision,
            revision
        );
    }
    root.close().await.unwrap();
    client.shutdown().await.unwrap();
    application.shutdown().await.unwrap();
}
