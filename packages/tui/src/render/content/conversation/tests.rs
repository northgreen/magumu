//! 自定义工具正文不能掩盖宿主状态，各终态必须保持显式可见
use super::*;
use proptest::prelude::*;

proptest! {
    #[test]
    fn truncation_keeps_exact_prefix_and_releases_removed_blocks(
        contents in prop::collection::vec("[a-z 中]{0,80}", 1..60),
        keep in any::<usize>(),
    ) {
        let mut ui = history_ui(&contents);
        let first = history(&ui, 42, &ToolIndex::cached(&ui, 1, 42));
        let keep = keep % contents.len();
        let mut next = ui.snapshot.clone();
        next.sessions.get_mut(&42).unwrap().messages.truncate(keep);
        drop(ui.replace_snapshot(next));
        let blocks = history(&ui, 42, &ToolIndex::cached(&ui, 1, 42));
        prop_assert_eq!(blocks.len(), keep * 2);
        for (old, new) in first.iter().zip(&blocks) {
            prop_assert!(std::sync::Arc::ptr_eq(&old.lines, &new.lines));
        }
        let cache = ui.history_lines.borrow();
        prop_assert_eq!(cache[&42].projected_messages, contents.len());
        prop_assert_eq!(cache[&42].ends.len(), keep);
        prop_assert_eq!(cache[&42].blocks.len(), keep * 2);
    }

    #[test]
    fn tool_identity_append_preserves_history_until_legacy_binding_changes(
        contents in prop::collection::vec("[a-z]{0,60}", 1..40),
        duplicate_legacy in any::<bool>(),
        run in 8u64..1000,
    ) {
        let mut ui = history_ui(&contents);
        let mut call = Message::text("assistant", "");
        call.calls.push(magumu_session_api::ToolCall {
            id: "same".into(), name: "sample".into(),
            arguments: serde_json::json!({}),
        });
        let mut result = Message::text("tool", contents[0].clone());
        result.call_id = Some("same".into());
        ui.snapshot.sessions.get_mut(&42).unwrap().messages.extend([call, result]);
        let first = history(&ui, 42, &ToolIndex::cached(&ui, 1, 42));
        let original_count = contents.len() + 2;
        let mut next = ui.snapshot.clone();
        let mut added = source("Executing");
        added.run = run;
        if !duplicate_legacy {
            added.id.push('!');
        }
        next.tools.push(added);
        drop(ui.replace_snapshot(next));
        let blocks = history(&ui, 42, &ToolIndex::cached(&ui, 1, 42));
        let rebuilt = Ui::new(ui.snapshot.clone());
        let expected = history(&rebuilt, 42,
            &ToolIndex::cached(&rebuilt, 1, 42));
        prop_assert_eq!(&blocks, &expected);
        let cache = ui.history_lines.borrow();
        prop_assert_eq!(cache[&42].projected_messages,
            original_count + if duplicate_legacy { 2 } else { 0 });
        if !duplicate_legacy {
            prop_assert_eq!(cache[&42].paired_scans, original_count);
            for (old, new) in first.iter().zip(&blocks).take(contents.len() * 2) {
                prop_assert!(std::sync::Arc::ptr_eq(&old.lines, &new.lines));
            }
        }
    }

    #[test]
    fn same_sequence_tool_identity_replacement_matches_fresh_history(
        contents in prop::collection::vec("[a-z]{0,60}", 1..40),
        run in 8u64..1000,
        change in 0u8..4,
    ) {
        let mut ui = history_ui(&contents);
        let mut call = Message::text("assistant", "");
        call.calls.push(magumu_session_api::ToolCall {
            id: "same".into(), name: "sample".into(),
            arguments: serde_json::json!({}),
        });
        ui.snapshot.sessions.get_mut(&42).unwrap().messages.push(call);
        let first = history(&ui, 42, &ToolIndex::cached(&ui, 1, 42));
        let mut next = ui.snapshot.clone();
        match change {
            0 => next.tools[0].run = run,
            1 => next.tools[0].id.push('!'),
            2 => next.tools[0].name.push('!'),
            _ => next.tools[0].agent = run,
        }
        drop(ui.replace_snapshot(next));
        let blocks = history(&ui, 42, &ToolIndex::cached(&ui, 1, 42));
        let rebuilt = Ui::new(ui.snapshot.clone());
        let expected = history(&rebuilt, 42,
            &ToolIndex::cached(&rebuilt, 1, 42));
        prop_assert_eq!(&blocks, &expected);
        for (old, new) in first.iter().zip(&blocks).take(contents.len() * 2) {
            prop_assert!(std::sync::Arc::ptr_eq(&old.lines, &new.lines));
        }
        let cache = ui.history_lines.borrow();
        prop_assert_eq!(cache[&42].projected_messages, contents.len() + 2);
    }

    #[test]
    fn authoritative_progress_keeps_history_work_constant(
        contents in prop::collection::vec("[a-z 中]{0,80}", 1..60),
        updates in prop::collection::vec("[a-z]{0,30}", 1..12),
    ) {
        let mut ui = history_ui(&contents);
        let first_index = ToolIndex::cached(&ui, 1, 42).lookup.clone();
        let first = history(&ui, 42, &ToolIndex::cached(&ui, 1, 42));
        for progress in updates {
            let mut next = ui.snapshot.clone();
            next.tools[0].progress = progress;
            // Deliberately keep the sequence and context_revision unchanged.
            drop(ui.replace_snapshot(next));
            let index = ToolIndex::cached(&ui, 1, 42);
            prop_assert!(std::sync::Arc::ptr_eq(&first_index, &index.lookup));
            let blocks = history(&ui, 42, &index);
            prop_assert_eq!(blocks.len(), first.len());
            for (old, new) in first.iter().zip(&blocks) {
                prop_assert!(std::sync::Arc::ptr_eq(&old.lines, &new.lines));
            }
            let cache = ui.history_lines.borrow();
            let cached = &cache[&42];
            prop_assert_eq!(cached.projected_messages, contents.len());
            prop_assert_eq!(cached.paired_scans, contents.len());
        }
    }

    #[test]
    fn append_projects_and_pairs_only_the_new_suffix(
        contents in prop::collection::vec("[a-z]{0,60}", 1..40),
        suffix in prop::collection::vec("[a-z 中]{0,60}", 1..20),
    ) {
        let mut ui = history_ui(&contents);
        let first = history(&ui, 42, &ToolIndex::cached(&ui, 1, 42));
        for (offset, content) in suffix.iter().enumerate() {
            let mut next = ui.snapshot.clone();
            next.sessions.get_mut(&42).unwrap().messages.push(
                Message::text("user", content.clone()),
            );
            drop(ui.replace_snapshot(next));
            let blocks = history(&ui, 42, &ToolIndex::cached(&ui, 1, 42));
            for (old, new) in first.iter().zip(&blocks) {
                prop_assert!(std::sync::Arc::ptr_eq(&old.lines, &new.lines));
            }
            let cache = ui.history_lines.borrow();
            prop_assert_eq!(cache[&42].projected_messages,
                contents.len() + offset + 1);
            prop_assert_eq!(cache[&42].paired_scans,
                contents.len() + offset + 1);
        }
    }

    #[test]
    fn same_sequence_rewrite_and_shrink_match_fresh_history(
        contents in prop::collection::vec("[a-z]{1,60}", 1..60),
        change in any::<usize>(),
        keep_suffix in any::<bool>(),
    ) {
        let mut ui = history_ui(&contents);
        let first = history(&ui, 42, &ToolIndex::cached(&ui, 1, 42));
        let changed = change % contents.len();
        let mut next = ui.snapshot.clone();
        let messages = &mut next.sessions.get_mut(&42).unwrap().messages;
        // Equal byte length defeats length-only invalidation as well.
        messages[changed].content.replace_range(..1, "!");
        if !keep_suffix {
            messages.truncate(changed + 1);
        }
        drop(ui.replace_snapshot(next));
        let blocks = history(&ui, 42, &ToolIndex::cached(&ui, 1, 42));
        let rebuilt = Ui::new(ui.snapshot.clone());
        let expected = history(&rebuilt, 42,
            &ToolIndex::cached(&rebuilt, 1, 42));
        prop_assert_eq!(&blocks, &expected);
        // User messages each produce a card and an empty separator block.
        for (old, new) in first.iter().zip(&blocks).take(changed * 2) {
            prop_assert!(std::sync::Arc::ptr_eq(&old.lines, &new.lines));
        }
        let cache = ui.history_lines.borrow();
        prop_assert_eq!(cache[&42].projected_messages,
            contents.len() + ui.snapshot.sessions[&42].messages.len() - changed);
    }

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
        awaiting_batch in any::<bool>(),
    ) {
        let mut tool = source(if awaiting_batch {
            "awaiting_batch"
        } else {
            "Completed"
        });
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
        if awaiting_batch {
            prop_assert!(card.lines[0].to_string().contains("等待同批工具"));
        }
    }
}
fn history_ui(contents: &[String]) -> Ui {
    let mut snapshot = magumu_session_api::Snapshot::default();
    snapshot.tools.push(source("Executing"));
    snapshot.sessions.insert(
        42,
        magumu_session_api::Session {
            recovery: Default::default(),
            id: 42,
            messages: contents
                .iter()
                .map(|text| Message::text("user", text.clone()))
                .collect(),
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
        },
    );
    Ui::new(snapshot)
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
    let mut ui = Ui::new(magumu_session_api::Snapshot::default());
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
        "awaiting_batch",
        "awaiting_resource",
    ] {
        let mut source = source(state);
        let mut ui = Ui::new(magumu_session_api::Snapshot::default());
        if matches!(state, "Rejected" | "Cancelled" | "Failed") {
            source.error = Some(magumu_session_api::Error::ToolUnavailable(
                "unavailable".into(),
            ));
        }
        if !matches!(
            state,
            "AwaitingApproval" | "Executing" | "awaiting_resource"
        ) {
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
        assert!(
            block.lines[0]
                .to_string()
                .contains(crate::feedback::tool_state(state))
        );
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
fn returned_tool_stays_visible_until_its_history_message_arrives() {
    let mut ui = history_ui(&[]);
    ui.snapshot.agents.insert(
        1,
        magumu_session_api::Agent {
            backend: None,
            id: 1,
            name: "等待测试".into(),
            role: "reviewer".into(),
            model: "local".into(),
            workspace: ".".into(),
            session: 42,
            current: None,
            queue: vec![],
            revision: 0,
            enabled: true,
        },
    );
    ui.snapshot.tools[0].state = "awaiting_batch".into();
    ui.snapshot.tools[0].finished_ms = Some(11);
    let blocks = build(&ui, 1);
    let card = blocks.iter().find(|block| block.tool.is_some()).unwrap();
    assert!(card.lines[0].to_string().contains("等待同批工具"));
    assert!(card.lines[0].to_string().ends_with("10ms"));
    assert_eq!(ui.snapshot.tools[0].output, None);
}
#[test]
fn reused_call_ids_are_not_guessed_for_legacy_messages() {
    let mut ui = Ui::new(magumu_session_api::Snapshot::default());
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
