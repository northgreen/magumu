//! 生成图验证身份、拓扑、状态与真实场景后端绘制。
use super::*;
use crate::{Ui, View};
use proptest::prelude::*;
use ratatui::{Terminal, backend::TestBackend, layout::Rect};

pub(super) fn task(id: Id, dependencies: Vec<Id>, state: TaskState) -> Task {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "title": format!("task-{id}"),
        "assigned": null,
        "state": state,
        "revision": 1,
        "lease": 0,
        "attempts": [],
        "result": null,
        "error": null,
        "authority": null,
        "acceptance": format!("verify-{id}"),
        "parent": null,
        "dependencies": dependencies,
    }))
    .unwrap()
}

fn snapshot(base: Id) -> Snapshot {
    // 双入口、双终点、fork/join、孤立节点及逆 ID 前置。
    let tasks = [
        task(base + 6, vec![], TaskState::Completed),
        task(base + 5, vec![], TaskState::Completed),
        task(base + 4, vec![base + 6], TaskState::Running),
        task(base + 3, vec![base + 6], TaskState::Paused),
        task(
            base + 2,
            vec![base + 4, base + 3, base + 5],
            TaskState::Blocked,
        ),
        task(base + 1, vec![base + 4], TaskState::AwaitingReview),
        task(base, vec![], TaskState::Unassigned),
    ];
    Snapshot {
        sequence: 1,
        tasks: tasks.into_iter().map(|t| (t.id, t)).collect(),
        ..Snapshot::default()
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]
    #[test]
    fn generated_dags_preserve_edges_and_selection(
        count in 1usize..48,
        seed in prop::collection::vec(any::<bool>(), 2304),
        selected in any::<usize>(),
        width in 8u16..160,
    ) {
        let mut snapshot = Snapshot::default();
        for i in 0..count {
            let id = (count - i) as Id;
            let dependencies = (0..i)
                .filter(|&p| seed[i * count + p])
                .map(|p| (count - p) as Id).collect();
            snapshot.tasks.insert(
                id, task(id, dependencies, TaskState::Queued),
            );
        }
        let items = items(&snapshot);
        let (ordered, cyclic) = order(&items);
        prop_assert!(!cyclic);
        prop_assert_eq!(ordered.len(), count);
        let positions: BTreeMap<_, _> = ordered.iter().enumerate()
            .map(|(row, &i)| (items[i].task_node.as_ref().unwrap().id, row))
            .collect();
        for item in &items {
            let node = item.task_node.as_ref().unwrap();
            for dependency in &node.dependencies {
                prop_assert!(positions[dependency] < positions[&node.id]);
            }
        }
        let selected = selected % count;
        let graph = layout(&items, selected, width);
        for (range, id) in &graph.nodes {
            prop_assert!(graph.lines[range.start].to_string()
                .contains(&format!("#{id} ")), "命中范围保留真实 ID");
        }
        let id = items[selected].task_node.as_ref().unwrap().id;
        prop_assert!(graph.lines[graph.selected.start].to_string()
            .contains(&format!("▸ #{id} ")), "选中 ID 应保持一致");
        for pair in ordered.windows(2) {
            prop_assert_eq!(navigate(&items, pair[0], 1), pair[1]);
            prop_assert_eq!(navigate(&items, pair[1], -1), pair[0]);
        }
        prop_assert!(graph.lines.len() <= count * 4 + 5);
    }

    #[test]
    fn multiple_entries_exits_and_refresh_keep_action_identity(
        base in 1u64..10000,
    ) {
        let mut snapshot = snapshot(base);
        let original = items(&snapshot);
        let wide = layout(&original, 4, 120);
        let text = wide.lines.iter().map(ToString::to_string)
            .collect::<Vec<_>>().join("\n");
        prop_assert!(text.contains('┌'));
        prop_assert!(text.contains('▼'));
        prop_assert!(text.contains("人工审查"));
        let mut ui = Ui::new(snapshot.clone());
        ui.select_view(View::Tasks).unwrap();
        let window = task_window(&ui);
        ui.focus_window(window).unwrap();
        crate::prepare(&mut ui, Rect::new(0, 0, 120, 50));
        ui.navigate(1);
        let id = ui.task().unwrap().id;
        snapshot.tasks.get_mut(&id).unwrap().state = TaskState::Paused;
        snapshot.tasks.insert(base - 1,
            task(base - 1, vec![], TaskState::Unassigned));
        snapshot.sequence += 1;
        ui.update(snapshot);
        prop_assert_eq!(ui.task().unwrap().id, id);
        prop_assert_eq!(&ui.task().unwrap().state, &TaskState::Paused);
        let selection = ui.desktop.window(window).unwrap().viewport.selection;
        prop_assert_eq!(ui.snapshot.tasks.keys().nth(selection), Some(&id));
        for key in ["a", "p", "r"] {
            let command = crate::key_action(&mut ui,
                crate::keymap::parse_key(key).unwrap()).unwrap().unwrap();
            let target = match command {
                magumu_orchestration::Command::Accept { task, .. }
                | magumu_orchestration::Command::Pause { task, .. }
                | magumu_orchestration::Command::Resume { task, .. } => task,
                _ => panic!("任务键应交由全局 Action 生成管理命令"),
            };
            prop_assert_eq!(target, id);
            prop_assert_eq!(&ui.task().unwrap().state, &TaskState::Paused);
        }
        let changed = items(&ui.snapshot);
        let graph = layout(&changed, selection, 120);
        prop_assert!(graph.lines[graph.selected.start + 1].to_string()
            .contains("暂停"));
    }

    #[test]
    fn test_backend_renders_wide_narrow_resize_and_selected_details(
        base in 1u64..10000,
    ) {
        let mut ui = Ui::new(snapshot(base));
        ui.select_view(View::Tasks).unwrap();
        let window = task_window(&ui);
        ui.focus_window(window).unwrap();
        for width in [120, 56, 120] {
            let screen = screen(&mut ui, width, 60);
            if let Ok(directory) = std::env::var("MAGUMU_DAG_SCREEN_DIR") {
                std::fs::write(format!("{directory}/dag-{width}.txt"), &screen)
                    .unwrap();
            }
            prop_assert!(screen.contains("DAG"), "width={}\n{}", width, screen);
            prop_assert!(screen.contains('●') || screen.contains('▸'));
            prop_assert!(screen.contains("verify-"));
            prop_assert!(screen.contains("前置"));
            if width == 120 {
                prop_assert!(screen.contains('▼'));
            }
        }
        let placement = ui.desktop.arrange(ui.last_area).into_iter()
            .find(|place| place.window == window).unwrap();
        let view = ui.desktop.window(window).unwrap();
        let inner = view.content_rect(placement.area);
        let (row, target) = {
            let layouts = ui.wrap_cache.borrow();
            let layout = &layouts[&(
                view.buffer, inner.width, view.viewport.selection,
            )];
            let (range, id) = &layout.task_nodes[1];
            (layout.screen_line(range.start), *id)
        };
        let y = inner.y + row as u16 - view.viewport.scroll;
        prop_assert_eq!(crate::render::task_at(&ui, window, inner.x, y),
            Some(target));
        ui.click(inner.x, y).unwrap();
        prop_assert_eq!(ui.task().unwrap().id, target);
    }
}

fn task_window(ui: &Ui) -> crate::framework::WindowId {
    ui.desktop
        .windows()
        .find(|window| {
            ui.desktop.buffer(window.buffer).unwrap().content.kind
                == crate::BufferKind::Tasks
        })
        .unwrap()
        .id
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn metadata_uses_authoritative_review_shadow_and_blocked_reason(
        base in 1u64..10000,
        automatic in any::<bool>(),
        accepted in any::<bool>(),
        stale in any::<bool>(),
    ) {
        let mut snapshot = snapshot(base);
        let metadata = magumu_orchestration::TaskMetadata {
            artifact: Some(if stale { base + 1 } else { base }),
            review_blocked: Some(format!("blocked-{base}")),
            shadow: Some(magumu_orchestration::TaskShadow {
                executor: None,
                authority: None,
                ceiling: None,
                handoff_ceilings: vec![],
                title: format!("shadow-{base}"),
                acceptance: format!("shadow-verify-{base}"),
                budget: Default::default(),
                usage: Default::default(),
                dependencies: vec![base + 6],
            }),
            reviews: vec![magumu_orchestration::TaskReview {
                automatic,
                reviewer: Some(base + 10),
                run: Some(base + 20),
                artifact: base,
                verdict: magumu_orchestration::ReviewVerdict {
                    accepted,
                    reason: format!("review-{base}"),
                },
            }],
            ..Default::default()
        };
        let mut serialized = serde_json::to_value(&snapshot).unwrap();
        serialized["task_metadata"] = serde_json::json!({
            base.to_string(): metadata,
        });
        snapshot = serde_json::from_value(serialized).unwrap();
        let items = items(&snapshot);
        let document = crate::components::document::NativeDocument::capture(
            crate::render::content::Projection {
                blocks: vec![], lines: vec![], pages: vec![],
                items: items.clone(),
            },
        ).unwrap();
        prop_assert_eq!(&document.items[0].task_node, &items[0].task_node);
        let graph = layout(&items, 0, 120);
        let text = graph.lines.iter().map(ToString::to_string)
            .collect::<Vec<_>>().join("\n");
        prop_assert!(text.contains(if automatic {
            "自动审查"
        } else { "人工审查" }), "保留审查模式");
        prop_assert!(text.contains(if accepted { "通过" } else { "驳回" }),
            "保留审查结论");
        prop_assert!(text.contains(&format!("shadow-{base}")), "显示 shadow");
        prop_assert!(text.contains(&format!("blocked-{base}")), "显示阻塞原因");
        prop_assert!(text.contains(&format!("review-{base}")), "显示审查依据");
        prop_assert_eq!(text.contains("历史"), stale);
        prop_assert_eq!(&snapshot.tasks[&base].state, &TaskState::Unassigned);
    }
}

fn screen(ui: &mut Ui, width: u16, height: u16) -> String {
    crate::prepare(ui, Rect::new(0, 0, width, height));
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| crate::render(frame, ui)).unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .chunks(width as usize)
        .map(row_text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn row_text(row: &[ratatui::buffer::Cell]) -> String {
    use unicode_width::UnicodeWidthStr;
    let mut text = String::new();
    let mut column = 0;
    while column < row.len() {
        let symbol = row[column].symbol();
        text.push_str(symbol);
        column += symbol.width().max(1);
    }
    text
}

#[test]
fn empty_graph_and_corrupt_cycle_have_explicit_feedback() {
    assert!(layout(&[], 0, 1).lines[0].to_string().contains("暂无任务"));
    proptest!(|(base in 1u64..10000)| {
        let mut snapshot = Snapshot::default();
        snapshot.tasks.insert(base,
            task(base, vec![base + 1], TaskState::Blocked));
        snapshot.tasks.insert(base + 1,
            task(base + 1, vec![base], TaskState::Blocked));
        let graph = layout(&items(&snapshot), 1, 80);
        prop_assert!(graph.lines[0].to_string().contains("检测到环"));
        prop_assert!(graph.lines[graph.selected.start].to_string()
            .contains(&format!("#{} ", base + 1)), "异常图仍可选择");
    });
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]
    #[test]
    fn large_graph_canvas_stays_linear_and_narrow_safe(
        count in 128usize..4097,
    ) {
        let mut snapshot = Snapshot::default();
        for index in 0..count {
            let id = index as Id;
            let dependencies = id.checked_sub(1).into_iter().collect();
            snapshot.tasks.insert(
                id, task(id, dependencies, TaskState::Queued),
            );
        }
        let items = items(&snapshot);
        let graph = layout(&items, count - 1, 8);
        prop_assert_eq!(graph.lines.len(), count * 4 + 5);
        prop_assert!(graph.lines[graph.selected.start].to_string()
            .starts_with("▼─▸"));
        prop_assert_eq!(navigate(&items, count - 1, isize::MAX), count - 1);
        prop_assert_eq!(navigate(&items, 0, isize::MIN), 0);
    }

    #[test]
    fn hidden_tasks_wait_until_visible_before_graph_projection(
        base in 1u64..10000,
    ) {
        let mut ui = Ui::new(snapshot(base));
        ui.select_view(View::Tasks).unwrap();
        let window = task_window(&ui);
        let buffer = ui.desktop.window(window).unwrap().buffer;
        crate::prepare(&mut ui, Rect::new(0, 0, 120, 60));
        let revision = ui.desktop.buffer(buffer).unwrap().revision;
        ui.select_view(View::Agents).unwrap();
        let mut changed = ui.snapshot.clone();
        changed.sequence += 1;
        changed.tasks.get_mut(&base).unwrap().title = format!("changed-{base}");
        ui.update(changed);
        crate::prepare(&mut ui, Rect::new(0, 0, 120, 60));
        prop_assert_eq!(ui.desktop.buffer(buffer).unwrap().revision, revision);
        ui.select_view(View::Tasks).unwrap();
        crate::prepare(&mut ui, Rect::new(0, 0, 120, 60));
        prop_assert!(ui.desktop.buffer(buffer).unwrap().content.items[0]
            .text.contains(&format!("changed-{base}")), "显示时投影新快照");
    }
}
