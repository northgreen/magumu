//! 排版经过共享池，等待中的版本和几何变化保持上次成功缓存。
use super::*;
use composition_host::compute::ComputePool;
use proptest::prelude::*;

fn fixture(width: u16, text: String) -> (Rc<RefCell<Ui>>, Key, Rect) {
    let mut ui = Ui::empty(magumu_session_api::Snapshot::default());
    let area = Rect::new(0, 0, width + 2, 12);
    ui.last_area = area;
    let tab = ui.desktop.create_tab("layout-budget");
    let mut content = crate::AppBuffer::extension();
    content.lines = vec![Line::raw(text)];
    let buffer = ui.desktop.create_buffer("layout", content);
    let window = ui.desktop.add_tiled(tab, buffer, true).unwrap();
    let place = ui.desktop.arrange(area).into_iter().next().unwrap();
    let width = ui
        .desktop
        .window(window)
        .unwrap()
        .content_rect(place.area)
        .width
        .max(1);
    prepare_sync(&mut ui, area);
    let key = (buffer, width, 0);
    let source = ui.desktop.buffer_mut(buffer).unwrap();
    source.content.lines.push(Line::raw("pending"));
    source.revision += 1;
    (Rc::new(RefCell::new(ui)), key, area)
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
        assert!(state.borrow().document_compute_busy);
    }
    release.send(()).unwrap();
    waiter.await.unwrap();
    worker.await.unwrap();
}

// 首项占住串行提交点，后续任务的计算入口记录真实执行的键。
async fn queued_identity_case(
    width: u16,
    text: &str,
    changes: u8,
    change: u8,
    shared: bool,
) {
    use crate::framework::{Dimension, FloatPlacement};
    use std::sync::Mutex;

    let (state, _, area) = fixture(width, text.to_owned());
    let placement = FloatPlacement {
        width: Dimension::Cells(width / 2),
        height: Dimension::Cells(6),
        ..Default::default()
    };
    let (target, buffer, replacement) = {
        let mut ui = state.borrow_mut();
        let tab = ui.desktop.active_tab().unwrap();
        let mut content = crate::AppBuffer::extension();
        content.lines = vec![Line::raw(text.to_owned())];
        let buffer = ui.desktop.create_buffer("queued", content.clone());
        let target = ui
            .desktop
            .open_float(tab, buffer, placement.clone(), true)
            .unwrap();
        if shared {
            ui.desktop
                .open_float(tab, buffer, placement.clone(), true)
                .unwrap();
        }
        let live = ui.desktop.create_buffer("live", content.clone());
        ui.desktop
            .open_float(tab, live, placement.clone(), true)
            .unwrap();
        let replacement = ui.desktop.create_buffer("replacement", content);
        ui.desktop
            .set_buffer_tabs(target, Some(vec![buffer, replacement]))
            .unwrap();
        (target, buffer, replacement)
    };
    let keys = plan(&state.borrow(), area)
        .into_iter()
        .map(|job| job.key)
        .collect::<Vec<_>>();
    assert_eq!(keys.len(), 3);
    assert_eq!(keys[1].0, buffer);
    let pool = ComputePool::new(1, 1, 4, 1_048_576).unwrap();
    let (release, worker) = occupy(pool.clone()).await;
    let computed = Arc::new(Mutex::new(Vec::new()));
    let observed = computed.clone();
    let pending = prepare_with_run(&pool, &state, area, move |job| {
        observed.lock().unwrap().push(job.key);
        run_job(job)
    });
    tokio::pin!(pending);
    tokio::select! {
        biased;
        result = &mut pending => panic!("未等待共享池：{result:?}"),
        _ = std::future::ready(()) => {}
    }
    assert_eq!(pool.status().waiting, 1);
    assert!(computed.lock().unwrap().is_empty());
    {
        let mut ui = state.borrow_mut();
        for step in 0..changes {
            match change {
                0 => {
                    let next = if step % 2 == 0 { replacement } else { buffer };
                    ui.desktop.bind(target, next).unwrap();
                }
                1 => {
                    let mut resized = placement.clone();
                    resized.width =
                        Dimension::Cells(width / 2 + 1 + u16::from(step % 2));
                    ui.desktop.set_float(target, resized).unwrap();
                }
                2 => {
                    ui.desktop.buffer_mut(buffer).unwrap().revision += 1;
                }
                _ => {
                    ui.desktop.viewport_mut(target).unwrap().selection =
                        usize::from(step) + 1;
                }
            }
        }
        if change == 0 {
            ui.desktop.bind(target, replacement).unwrap();
        }
    }
    release.send(()).unwrap();
    pending.await.unwrap();
    worker.await.unwrap();
    let expected = if shared && change != 2 {
        keys.clone()
    } else {
        vec![keys[0], keys[2]]
    };
    assert_eq!(*computed.lock().unwrap(), expected);
    let ui = state.borrow();
    // 首项与未改变的末项都正常发布，局部失效不会终止整批。
    for key in [keys[0], keys[2]] {
        assert!(
            ui.wrap_cache.borrow()[&key]
                .current(ui.desktop.buffer(key.0).unwrap().revision)
        );
    }
    assert!(ui.document_failures.is_empty());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]

    #[test]
    fn queued_stale_jobs_skip_compute_and_keep_live_shared_windows(
        width in 16u16..80,
        text in "[a-z中]{1,96}",
        changes in 1u8..12,
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(async {
            for change in 0..4 {
                for shared in [false, true] {
                    queued_identity_case(
                        width, &text, changes, change, shared,
                    ).await;
                }
            }
        });
    }

    #[test]
    fn layout_pool_route_discards_late_revision_and_geometry(
        width in 8u16..80,
        text in "[a-z中]{1,96}",
        change_geometry in any::<bool>(),
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(async {
            let pool = ComputePool::new(1, 1, 4, 1_048_576).unwrap();
            let (state, key, area) = fixture(width, text);
            let old = state.borrow().wrap_cache.borrow()[&key].clone();
            let blocks = state.borrow().block_layouts.borrow()
                [&(key.0, key.1)].clone();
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
            assert!(Arc::ptr_eq(
                &old, &state.borrow().wrap_cache.borrow()[&key]
            ));
            if change_geometry {
                state.borrow_mut().last_area.width += 1;
            } else {
                state.borrow_mut().desktop.buffer_mut(key.0)
                    .unwrap().revision += 1;
            }
            release.send(()).unwrap();
            pending.await.unwrap();
            worker.await.unwrap();
            let ui = state.borrow();
            assert!(Arc::ptr_eq(&old, &ui.wrap_cache.borrow()[&key]));
            assert!(Arc::ptr_eq(
                &blocks, &ui.block_layouts.borrow()[&(key.0, key.1)]
            ));
            assert!(!ui.document_failures.contains_key(&key));
        });
    }

    #[test]
    fn layout_budget_rejection_keeps_frame_and_retries(
        width in 8u16..80,
        text in "[a-z中]{1,96}",
        busy in any::<bool>(),
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(async {
            let (state, key, area) = fixture(width, text);
            let old = state.borrow().wrap_cache.borrow()[&key].clone();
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
                assert!(Arc::ptr_eq(&old, &ui.wrap_cache.borrow()[&key]));
                assert_eq!(ui.document_failures.contains_key(&key), !busy);
                assert_eq!(ui.layout_retry_pending, busy);
                assert!(ui.notification_messages().iter()
                    .any(|entry| entry.message.contains("保留上次画面")));
                assert_eq!(plan(&ui, area).len(), usize::from(busy));
            }
            // 超预算按当前版本记录；正文变化后才再次尝试。
            if !busy {
                state.borrow_mut().desktop.buffer_mut(key.0)
                    .unwrap().revision += 1;
            }
            let available = ComputePool::new(1, 1, 1, 1_048_576).unwrap();
            prepare(&available, &state, area).await.unwrap();
            {
                let ui = state.borrow();
                assert!(ui.wrap_cache.borrow()[&key].current(
                    ui.desktop.buffer(key.0).unwrap().revision
                ));
                assert!(!Arc::ptr_eq(&old, &ui.wrap_cache.borrow()[&key]));
                assert!(ui.document_failures.is_empty());
                assert!(!ui.document_compute_busy);
            }
            if busy {
                state.borrow_mut().desktop.buffer_mut(key.0)
                    .unwrap().revision += 1;
                busy_episode(&pool, &state, area).await;
                prepare(&available, &state, area).await.unwrap();
                assert!(!state.borrow().document_compute_busy);
            }
        });
    }

    #[test]
    fn layout_plan_shares_previous_indexes_until_worker_runs(
        width in 8u16..80,
        text in "[a-z中]{1,96}",
    ) {
        let (state, key, area) = fixture(width, text);
        let ui = state.borrow();
        let job = plan(&ui, area).pop().unwrap();
        let old = ui.wrap_cache.borrow()[&key].clone();
        let blocks = ui.block_layouts.borrow()[&(key.0, key.1)].clone();
        assert!(Arc::ptr_eq(&old, &job.wrapped));
        assert!(Arc::ptr_eq(&blocks, &job.block_layout));
        let next = job.run().unwrap();
        assert!(!Arc::ptr_eq(&old, &next.wrapped));
        assert!(Arc::ptr_eq(&blocks, &next.block_layout));
        assert!(!old.current(next.revision));
    }

    #[test]
    fn layout_oversized_first_window_allows_later_window(
        width in 16u16..80,
        repeat in 20_000usize..25_000,
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(async {
            let (state, first, area) = fixture(width, "中".repeat(repeat));
            let second = {
                let mut ui = state.borrow_mut();
                let tab = ui.desktop.active_tab().unwrap();
                let mut content = crate::AppBuffer::extension();
                content.lines = vec![Line::raw(width.to_string())];
                let buffer = ui.desktop.create_buffer("second", content);
                ui.desktop.add_tiled(tab, buffer, true).unwrap();
                buffer
            };
            let jobs = plan(&state.borrow(), area);
            assert_eq!(jobs.len(), 2);
            assert_eq!(jobs[0].key.0, first.0);
            let failed = jobs[0].key;
            let accepted = jobs[1].key;
            assert_eq!(accepted.0, second);
            let limit = jobs[1].payload_bytes();
            assert!(jobs[0].payload_bytes() > limit);
            let pool = ComputePool::new(1, 1, 2, limit).unwrap();
            prepare(&pool, &state, area).await.unwrap();
            let ui = state.borrow();
            assert!(ui.document_failures.contains_key(&failed));
            assert!(ui.wrap_cache.borrow()[&accepted].current(
                ui.desktop.buffer(second).unwrap().revision
            ));
            assert!(!ui.layout_retry_pending);
        });
    }

    #[test]
    fn tool_hit_rejects_new_indexes_until_matching_frame_is_published(
        width in 16u16..80,
        first_call in 1u64..10_000,
        changed_geometry in any::<bool>(),
    ) {
        use crate::components::document::ToolRef;
        let (state, key, area) = fixture(width, first_call.to_string());
        let mut ui = state.borrow_mut();
        let id = ui.desktop.windows().next().unwrap().id;
        let block = |call: u64| NativeBlock {
            lines: Arc::new(vec![Line::raw(call.to_string())]),
            tool: Some(ToolRef { run: first_call, call: call.to_string() }),
            ..Default::default()
        };
        {
            let source = ui.desktop.buffer_mut(key.0).unwrap();
            source.content.lines.clear();
            source.content.blocks = vec![block(first_call)];
            source.revision += 1;
        }
        prepare_sync(&mut ui, area);
        finish_prepare(&mut ui, area);
        let inner = ui.document_frames[&id].key.2;
        assert_eq!(super::super::tool_at(&ui, id, inner.x, inner.y),
            Some(ToolRef { run: first_call, call: first_call.to_string() }));
        {
            let source = ui.desktop.buffer_mut(key.0).unwrap();
            source.content.blocks = vec![block(first_call + 1)];
            source.revision += 1;
        }
        let next = plan(&ui, area).pop().unwrap().run().unwrap();
        ui.wrap_cache.borrow_mut().insert(next.key, next.wrapped);
        ui.block_layouts.borrow_mut().insert(
            (next.key.0, next.key.1), next.block_layout,
        );
        assert!(super::super::tool_at(&ui, id, inner.x, inner.y).is_none());
        finish_prepare(&mut ui, area);
        assert_eq!(super::super::tool_at(&ui, id, inner.x, inner.y),
            Some(ToolRef {
                run: first_call,
                call: (first_call + 1).to_string(),
            }));
        if changed_geometry {
            ui.document_frames.get_mut(&id).unwrap().key.2.width += 1;
        } else {
            ui.document_frames.get_mut(&id).unwrap().key.0 =
                crate::framework::BufferId(key.0.0 + 1);
        }
        assert!(super::super::tool_at(&ui, id, inner.x, inner.y).is_none());
    }
}
#[test]
fn two_warm_windows_publish_matching_frames_and_tool_indexes() {
    use crate::components::document::ToolRef;

    fn block(text: &str, call: &str) -> NativeBlock {
        NativeBlock {
            lines: Arc::new(vec![Line::raw(text.to_owned())]),
            tool: Some(ToolRef {
                run: 1,
                call: call.to_owned(),
            }),
            ..Default::default()
        }
    }
    fn frame_text(ui: &Ui, window: WindowId) -> String {
        ui.document_frames[&window]
            .cells
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }
    fn publish(ui: &mut Ui, area: Rect, job: Job) {
        let job = job.run().unwrap();
        restore_readers(ui, job.key, &job.wrapped, &job.block_layout, true);
        ui.wrap_cache.borrow_mut().insert(job.key, job.wrapped);
        ui.block_layouts
            .borrow_mut()
            .insert((job.key.0, job.key.1), job.block_layout);
        finish_prepare(ui, area);
    }

    let mut ui = Ui::empty(Default::default());
    let area = Rect::new(0, 0, 120, 20);
    ui.last_area = area;
    let tab = ui.desktop.create_tab("two-warm-windows");
    let mut buffers = Vec::new();
    let mut windows = Vec::new();
    for (text, call) in [("OLD-A", "old-a"), ("OLD-B", "old-b")] {
        let mut content = crate::AppBuffer::extension();
        content.blocks = vec![block(text, call)];
        let buffer = ui.desktop.create_buffer(text, content);
        let window = ui.desktop.add_tiled(tab, buffer, true).unwrap();
        let viewport = ui.desktop.viewport_mut(window).unwrap();
        viewport.follow = false;
        viewport.scroll = 0;
        buffers.push(buffer);
        windows.push(window);
    }
    prepare_sync(&mut ui, area);
    finish_prepare(&mut ui, area);
    assert!(frame_text(&ui, windows[0]).contains("OLD-A"));
    assert!(frame_text(&ui, windows[1]).contains("OLD-B"));
    let old_b_revision = ui.document_frames[&windows[1]].key.1;

    // 真实多窗口发布缺陷：A完成时，B的旧单元格必须保留原版本。
    for (buffer, text, call) in [
        (buffers[0], "NEW-A", "new-a"),
        (buffers[1], "NEW-B", "new-b"),
    ] {
        let source = ui.desktop.buffer_mut(buffer).unwrap();
        source.content.blocks = vec![block(text, call)];
        source.revision += 1;
    }
    let mut jobs = plan(&ui, area).into_iter();
    let first = jobs.next().unwrap();
    let second = jobs.next().unwrap();
    assert!(jobs.next().is_none());
    assert_eq!(first.key.0, buffers[0]);
    assert_eq!(second.key.0, buffers[1]);
    let second_key = second.key;
    publish(&mut ui, area, first);
    assert!(frame_text(&ui, windows[0]).contains("NEW-A"));
    assert_eq!(ui.document_frames[&windows[1]].key.1, old_b_revision);
    assert!(frame_text(&ui, windows[1]).contains("OLD-B"));
    assert!(!frame_text(&ui, windows[1]).contains("NEW-B"));
    let inner = ui.document_frames[&windows[1]].key.2;
    assert!(
        super::super::tool_at(&ui, windows[1], inner.x, inner.y,).is_none()
    );

    publish(&mut ui, area, second);
    let revision = ui.desktop.buffer(buffers[1]).unwrap().revision;
    assert_eq!(ui.document_frames[&windows[1]].key.1, revision);
    assert!(ui.wrap_cache.borrow()[&second_key].current(revision));
    assert!(
        ui.block_layouts.borrow()[&(second_key.0, second_key.1)]
            .current(revision)
    );
    assert!(frame_text(&ui, windows[1]).contains("NEW-B"));
    assert!(!frame_text(&ui, windows[1]).contains("OLD-B"));
    assert_eq!(
        super::super::tool_at(&ui, windows[1], inner.x, inner.y,),
        Some(ToolRef {
            run: 1,
            call: "new-b".into()
        })
    );
}
