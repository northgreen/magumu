//! 场景帧共享身份、排版池路由及迟到结果回归。
use super::*;
use composition_host::{Application, compute::ComputePool};
use proptest::prelude::*;

fn tree(text: String) -> Arc<Tree> {
    use crate::scene::{Batch, Content, Edit, Geometry, Node, Overflow, Run};
    let mut tree = Tree::default();
    tree.apply(
        Batch {
            revision: 0,
            edits: vec![
                Edit::Put {
                    node: Node {
                        id: 1,
                        click: None,
                        highlight: None,
                        geometry: Geometry::default(),
                        content: Content::Text {
                            runs: vec![Run {
                                text,
                                groups: vec![],
                                highlight: None,
                            }],
                            overflow: Overflow::Wrap,
                        },
                    },
                },
                Edit::Root { id: 1 },
            ],
        },
        &Default::default(),
    )
    .unwrap();
    Arc::new(tree)
}

fn job(width: u16, text: String) -> Job {
    let tree = tree(text);
    Job {
        window: WindowId(1),
        key: Key {
            buffer: BufferId(1),
            scene: SceneIdentity(tree.identity.clone()),
            revision: tree.revision(),
            area: Rect::new(0, 0, width, 8),
            offsets: vec![],
            theme: 0,
            focused: true,
        },
        tree,
        theme: Arc::new(ResolvedTheme::default()),
        previous: None,
    }
}

async fn fixture(
    application: &Application,
    parent: &composition_compat::GuestContext,
    width: u16,
    text: String,
) -> (Rc<RefCell<Ui>>, WindowId, Rect) {
    let mut ui = Ui::empty(magumu_session_api::Snapshot::default());
    let (changes, _receiver) = tokio::sync::watch::channel(0);
    ui.appearance = Some(
        crate::components::appearance::install(application, parent, changes)
            .await
            .unwrap(),
    );
    let area = Rect::new(0, 0, width + 2, 12);
    ui.last_area = area;
    let tab = ui.desktop.create_tab("scene-budget");
    let mut content = crate::AppBuffer::extension();
    content.scene = Some(crate::components::surface::Content {
        owner: parent.identity(),
        tree: tree(text),
    });
    let buffer = ui.desktop.create_buffer("scene", content);
    let window = ui.desktop.add_tiled(tab, buffer, true).unwrap();
    let state = Rc::new(RefCell::new(ui));
    prepare(&application.compute(), &state, area).await.unwrap();
    advance(&mut state.borrow_mut(), window);
    (state, window, area)
}

fn advance(ui: &mut Ui, window: WindowId) {
    let buffer = ui.desktop.window(window).unwrap().buffer;
    let source = ui.desktop.buffer_mut(buffer).unwrap();
    let tree = Arc::make_mut(&mut source.content.scene.as_mut().unwrap().tree);
    tree.apply(
        crate::scene::Batch {
            revision: tree.revision(),
            edits: vec![],
        },
        &Default::default(),
    )
    .unwrap();
    source.revision += 1;
}

async fn occupy(
    pool: ComputePool,
) -> (
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let (entered, ready) = tokio::sync::oneshot::channel();
    let (release, wait) = tokio::sync::oneshot::channel();
    let worker = tokio::spawn(async move {
        pool.run(0, move || {
            let _ = entered.send(());
            let _ = wait.blocking_recv();
        })
        .await
        .unwrap();
    });
    ready.await.unwrap();
    (release, worker)
}

async fn busy_episode(pool: &ComputePool, state: &Rc<RefCell<Ui>>, area: Rect) {
    let count = || {
        state
            .borrow()
            .notification_messages()
            .iter()
            .filter(|entry| {
                entry.message.contains("计算池繁忙")
                    && entry.level == crate::notifications::Level::Debug
            })
            .count()
    };
    let before = count();
    let (release, worker) = occupy(pool.clone()).await;
    let waiter = pool.run(0, || ());
    tokio::pin!(waiter);
    tokio::select! {
        biased;
        result = &mut waiter => panic!("未等待容量：{result:?}"),
        _ = std::future::ready(()) => {}
    }
    for _ in 0..3 {
        state
            .borrow_mut()
            .notify(crate::notifications::Level::Debug, "hint");
        prepare(pool, state, area).await.unwrap();
        assert_eq!(count(), before + 1);
        assert!(state.borrow().scene_compute_busy);
    }
    release.send(()).unwrap();
    waiter.await.unwrap();
    worker.await.unwrap();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]

    #[test]
    fn scene_shared_frame_arc_identity_and_theme_geometry_reuse(
        width in 8u16..80,
        text in "[a-z中]{1,96}",
        theme in 1u64..1000,
    ) {
        let first = job(width, text);
        let source = first.tree.clone();
        let window = first.window;
        let (_, old) = first.run().unwrap();
        let shared = old.clone();
        assert!(Arc::ptr_eq(&old.cells, &shared.cells));
        assert!(Arc::ptr_eq(&old.layout, &shared.layout));
        assert!(Arc::ptr_eq(&old.engine, &shared.engine));
        let mut next_key = shared.key.clone();
        next_key.theme = theme;
        next_key.focused = !next_key.focused;
        let (_, next) = Job {
            window, key: next_key, tree: source,
            theme: Arc::new(ResolvedTheme::default()), previous: Some(shared),
        }.run().unwrap();
        assert!(Arc::ptr_eq(&old.layout, &next.layout));
        assert!(Arc::ptr_eq(&old.engine, &next.engine));
        assert!(!Arc::ptr_eq(&old.cells, &next.cells));
        assert_eq!(*old.cells, *next.cells);
    }

    #[test]
    fn scene_pool_route_discards_late_revision_and_geometry(
        width in 8u16..80,
        text in "[a-z中]{1,96}",
        change_geometry in any::<bool>(),
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let root = app.scope_root("scene-budget-test", vec![])
                .await.unwrap();
            let (state, window, area) = fixture(
                &app, &root.context(), width, text,
            ).await;
            let old = state.borrow().scene_frames[&window].clone();
            let pool = ComputePool::new(1, 1, 4, 1_048_576).unwrap();
            let (release, worker) = occupy(pool.clone()).await;
            let pending = prepare(&pool, &state, area);
            tokio::pin!(pending);
            tokio::select! {
                biased;
                result = &mut pending => panic!("未等待共享池：{result:?}"),
                _ = std::future::ready(()) => {}
            }
            assert_eq!(pool.status().active, 1);
            assert_eq!(pool.status().waiting, 1);
            if change_geometry {
                state.borrow_mut().last_area.width += 1;
            } else {
                advance(&mut state.borrow_mut(), window);
            }
            release.send(()).unwrap();
            pending.await.unwrap();
            worker.await.unwrap();
            {
                let ui = state.borrow();
                assert!(Arc::ptr_eq(
                    &old.cells, &ui.scene_frames[&window].cells,
                ));
                assert!(ui.scene_failures.is_empty());
            }
            root.close().await.unwrap();
            app.shutdown().await.unwrap();
        }));
    }

    #[test]
    fn scene_budget_rejection_keeps_frame_and_retries(
        width in 8u16..80,
        text in "[a-z中]{1,96}",
        busy in any::<bool>(),
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let root = app.scope_root("scene-retry-test", vec![])
                .await.unwrap();
            let (state, window, area) = fixture(
                &app, &root.context(), width, text,
            ).await;
            let old = state.borrow().scene_frames[&window].cells.clone();
            let pool = ComputePool::new(
                1, 1, 1, if busy { 1_048_576 } else { 1 },
            ).unwrap();
            if busy {
                busy_episode(&pool, &state, area).await;
            } else {
                prepare(&pool, &state, area).await.unwrap();
            }
            {
                let ui = state.borrow();
                assert!(Arc::ptr_eq(&old, &ui.scene_frames[&window].cells));
                assert_eq!(ui.scene_failures.contains_key(&window), !busy);
                assert_eq!(ui.layout_retry_pending, busy);
                assert!(ui.notification_messages().iter()
                    .any(|entry| entry.message.contains("保留上次画面")));
            }
            if !busy {
                advance(&mut state.borrow_mut(), window);
            }
            prepare(&app.compute(), &state, area).await.unwrap();
            {
                let ui = state.borrow();
                assert!(!Arc::ptr_eq(&old, &ui.scene_frames[&window].cells));
                assert!(ui.scene_failures.is_empty());
            }
            assert!(!state.borrow().scene_compute_busy);
            if busy {
                advance(&mut state.borrow_mut(), window);
                busy_episode(&pool, &state, area).await;
                prepare(&app.compute(), &state, area).await.unwrap();
                assert!(!state.borrow().scene_compute_busy);
            }
            root.close().await.unwrap();
            app.shutdown().await.unwrap();
        }));
    }

    #[test]
    fn scene_oversized_first_window_allows_later_window(
        width in 16u16..80,
        repeat in 20_000usize..25_000,
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let root = app.scope_root("scene-window-test", vec![])
                .await.unwrap();
            let (state, first, area) = fixture(
                &app, &root.context(), width, width.to_string(),
            ).await;
            let second = {
                let mut ui = state.borrow_mut();
                let first_buffer = ui.desktop.window(first).unwrap().buffer;
                let source = ui.desktop.buffer_mut(first_buffer).unwrap();
                source.content.scene.as_mut().unwrap().tree =
                    tree("中".repeat(repeat));
                source.revision += 1;
                let mut content = crate::AppBuffer::extension();
                content.scene = Some(crate::components::surface::Content {
                    owner: root.context().identity(),
                    tree: tree(width.to_string()),
                });
                let buffer = ui.desktop.create_buffer("second", content);
                let tab = ui.desktop.active_tab().unwrap();
                ui.desktop.add_tiled(tab, buffer, true).unwrap()
            };
            // 第一项源正文已超出此池预算，第二项保留小场景。
            let pool = ComputePool::new(1, 1, 2, 32_768).unwrap();
            prepare(&pool, &state, area).await.unwrap();
            {
                let ui = state.borrow();
                assert!(ui.scene_failures.contains_key(&first));
                assert!(ui.scene_frames.contains_key(&second));
                assert!(!ui.scene_failures.contains_key(&second));
                assert!(!ui.layout_retry_pending);
            }
            root.close().await.unwrap();
            app.shutdown().await.unwrap();
        }));
    }
}
