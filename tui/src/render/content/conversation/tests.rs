//! 自定义工具正文不能掩盖宿主状态，各终态必须保持显式可见
use super::*;
use proptest::prelude::*;

proptest! {
    #[test]
    fn cached_tool_lookup_survives_progress_and_rebuilds_after_replacement(
        progress in "[a-z 中]{0,100}",
        replacement_run in 8u64..1000,
    ) {
        let mut ui = Ui::new(Default::default());
        ui.snapshot.tools.push(source("Executing"));
        let first = ToolIndex::cached(&ui, 1, 42).lookup.clone();
        ui.snapshot.tools[0].progress = progress.clone();
        let next = ToolIndex::cached(&ui, 1, 42);
        prop_assert!(std::sync::Arc::ptr_eq(&first, &next.lookup));
        prop_assert_eq!(&next.find(Some(7), "same", None).unwrap().progress,
            &progress);

        let mut replacement = ui.snapshot.clone();
        replacement.tools[0].run = replacement_run;
        reconcile_history(&ui, &replacement);
        ui.snapshot = replacement;
        let index = ToolIndex::cached(&ui, 1, 42);
        prop_assert!(!std::sync::Arc::ptr_eq(&first, &index.lookup));
        prop_assert!(index.find(Some(7), "same", None).is_none());
        prop_assert_eq!(index.find(None, "same", None).unwrap().run,
            replacement_run);
    }

    #[test]
    fn live_tool_cards_reuse_lines_and_refresh_changed_progress(
        progress in "[a-z 中]{1,100}",
    ) {
        let mut ui = Ui::new(Default::default());
        let mut tool = source("Executing");
        let reference = ToolRef { run: tool.run, call: tool.id.clone() };
        ui.tool_views.insert((tool.run, tool.id.clone()),
            crate::components::tool_presenters::View {
                source: tool.clone(), owner: None,
                blocks: Some(vec![text(vec![Line::raw(progress.clone())])]),
                error: None, raw: Default::default(),
            });
        let before = tool_card(&ui, reference.clone(), Default::default(), Some(&tool));
        let repeated = tool_card(&ui, reference.clone(), Default::default(), Some(&tool));
        prop_assert!(std::sync::Arc::ptr_eq(&before.lines, &repeated.lines));
        prop_assert!(std::sync::Arc::ptr_eq(&before.children, &repeated.children));
        tool.progress = format!("new-{progress}");
        let changed = tool_card(&ui, reference, Default::default(), Some(&tool));
        prop_assert!(!std::sync::Arc::ptr_eq(&before.lines, &changed.lines));
        prop_assert!(changed.lines.iter().any(|line| {
            line.to_string() == tool.progress
        }), "工具卡须显示当前进度");
    }

    #[test]
    fn completed_duration_is_frozen_in_the_card(
        start in 0u64..1_000_000,
        elapsed in 0u64..100_000,
    ) {
        let mut tool = source("Completed");
        tool.started_ms = start;
        tool.finished_ms = Some(start + elapsed);
        let ui = Ui::new(Default::default());
        let card = tool_card(&ui, ToolRef {
            run: tool.run, call: tool.id.clone(),
        }, Default::default(), Some(&tool));
        let expected = crate::feedback::duration(elapsed);
        prop_assert!(card.lines[0].to_string().ends_with(&expected));
        prop_assert_eq!(crate::feedback::tool_duration(&tool, u64::MAX),
            expected);
    }
}
fn source(state: &str) -> ToolExecution {
    ToolExecution {
        tool_session: None,
        tool_generation: 1,
        approval: None,
        id: "same".into(),
        run: 7,
        agent: 1,
        name: "sample".into(),
        arguments: serde_json::json!({"path":"file"}),
        state: state.into(),
        output: None,
        error: None,
        progress: "old\nnew\n".into(),
        started_ms: 1,
        finished_ms: None,
    }
}

#[test]
fn language_switch_preserves_the_actual_completed_tool_card() {
    let mut source = source("Completed");
    source.finished_ms = Some(10);
    let mut ui = Ui::new(magumu_orchestration::Snapshot::default());
    let (changes, _) = tokio::sync::watch::channel(0);
    let locale = crate::localization::Localization::new(changes);
    ui.localization = Some(locale.clone());
    ui.sync_localization().unwrap();
    ui.tool_views.insert(
        (source.run, source.id.clone()),
        crate::components::tool_presenters::View {
            source: source.clone(),
            owner: None,
            blocks: Some(vec![text(vec![Line::raw("原始工具结果")])]),
            error: None,
            raw: Default::default(),
        },
    );
    let reference = ToolRef {
        run: 7,
        call: "same".into(),
    };
    let before =
        tool_card(&ui, reference.clone(), Default::default(), Some(&source));
    let revision = locale.status().unwrap().revision;
    locale
        .select(revision, magumu_i18n::Locale::English)
        .unwrap();
    ui.sync_localization().unwrap();
    let after =
        tool_card(&ui, reference.clone(), Default::default(), Some(&source));
    assert!(std::sync::Arc::ptr_eq(&before.lines, &after.lines));
    assert!(std::sync::Arc::ptr_eq(&before.children, &after.children));
    assert!(ui.tool_cards.borrow().contains_key(&reference));
    assert_eq!(ui.translation.label("which-key-title"), "Next key");
}
#[test]
fn host_status_survives_custom_body_and_each_terminal_kind_is_explicit() {
    for state in [
        "AwaitingApproval",
        "Executing",
        "Rejected",
        "Cancelled",
        "Failed",
        "Completed",
    ] {
        let mut source = source(state);
        let mut ui = Ui::new(magumu_orchestration::Snapshot::default());
        if matches!(state, "Rejected" | "Cancelled" | "Failed") {
            source.error = Some(magumu_orchestration::Error::ToolUnavailable(
                "unavailable".into(),
            ));
        }
        if !matches!(state, "AwaitingApproval" | "Executing") {
            source.finished_ms = Some(10);
        }
        ui.tool_views.insert(
            (source.run, source.id.clone()),
            crate::components::tool_presenters::View {
                source: source.clone(),
                owner: None,
                blocks: Some(vec![text(vec![Line::raw(
                    "CUSTOM CLAIMS SUCCESS",
                )])]),
                error: None,
                raw: Default::default(),
            },
        );
        let block = tool_card(
            &ui,
            ToolRef {
                run: 7,
                call: "same".into(),
            },
            Default::default(),
            Some(&source),
        );
        assert!(block.lines[0].to_string().contains(state));
        assert_eq!(block.children.len(), 1);
        assert!(block.lines.iter().any(|line| line.to_string() == "进度"));
        if source.error.is_some() {
            assert!(
                block.lines[0]
                    .style
                    .groups
                    .contains(&"diagnostic.error".into())
            );
            assert!(
                block
                    .lines
                    .iter()
                    .any(|line| line.to_string().contains("unavailable"))
            );
        }
    }
}
#[test]
fn reused_call_ids_are_not_guessed_for_legacy_messages() {
    let mut ui = Ui::new(magumu_orchestration::Snapshot::default());
    let mut first = source("Completed");
    first.agent = 1;
    let mut second = first.clone();
    second.run = 8;
    ui.snapshot.tools = vec![first, second];
    let index = ToolIndex::new(&ui, 1);
    assert!(index.find(None, "same", None).is_none());
    assert_eq!(index.find(Some(7), "same", Some("sample")).unwrap().run, 7);
    assert!(index.find(Some(7), "same", Some("other")).is_none());
}
