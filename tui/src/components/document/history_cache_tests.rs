//! 受检历史必须复用实际不可变来源，同时拒绝修改及取消的候选。
use super::*;
use proptest::prelude::*;
use std::cell::Cell;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

thread_local! {
    static CANCEL_AT: Cell<usize> = const { Cell::new(0) };
}

fn cancel_after_checked(checked: usize, token: &CancellationToken) {
    if CANCEL_AT.get() == checked {
        token.cancel();
    }
}

fn cancellable_cache(cancel_at: usize) -> HistoryCache {
    CANCEL_AT.set(cancel_at);
    HistoryCache {
        after_checked: Some(cancel_after_checked),
        ..Default::default()
    }
}

fn random_history(body: &str, count: usize) -> Projection {
    let mut projection = history(0);
    projection.blocks[0].lines = vec![Line::raw(body.to_owned()); count].into();
    projection
}

fn copy_projection(source: &Projection) -> Projection {
    Projection {
        blocks: source.blocks.clone(),
        lines: source.lines.clone(),
        items: source.items.clone(),
        pages: source.pages.clone(),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn appended_blocks_only_check_new_bodies(
        bodies in prop::collection::vec("[a-z 中]{1,100}", 1..64),
        suffix in "[a-z 中]{1,100}",
    ) {
        let token = CancellationToken::new();
        let mut projection = history(0);
        projection.blocks = bodies.iter().map(|body| NativeBlock {
            lines: vec![Line::raw(body.clone())].into(),
            ..Default::default()
        }).collect();
        let mut cache = HistoryCache::default();
        cache.capture(copy_projection(&projection), &token).unwrap();
        let checked = cache.checked_blocks;
        projection.blocks.push(NativeBlock {
            lines: vec![Line::raw(suffix)].into(),
            ..Default::default()
        });
        cache.capture(copy_projection(&projection), &token).unwrap();
        prop_assert_eq!(cache.checked_blocks, checked + 1);
        prop_assert_eq!(cache.checked_lines, bodies.len() as u64 + 1);
        prop_assert_eq!(cache.reused_blocks, bodies.len() as u64);

        // A new authoritative body always gets checked, even at the same slot.
        projection.blocks[0].lines =
            vec![Line::raw(format!("{}\u{1b}", bodies[0]))].into();
        let output = cache.capture(copy_projection(&projection), &token).unwrap();
        prop_assert_eq!(cache.checked_blocks, checked + 2);
        prop_assert_eq!(cache.checked_lines, bodies.len() as u64 + 2);
        prop_assert!(
            !output.blocks[0].lines[0].to_string().contains('\u{1b}'),
            "受检正文须清理控制字符"
        );
    }

    #[test]
    fn structural_certificates_reject_mutated_children_and_metadata(
        body in "[a-z 中]{1,100}",
        padding in 5u16..u16::MAX,
    ) {
        let token = CancellationToken::new();
        let mut projection = history(0);
        projection.blocks[0].card = Some((Style::default(), 1));
        projection.blocks[0].children = vec![NativeBlock {
            lines: vec![Line::raw(body.clone())].into(),
            ..Default::default()
        }].into();
        let mut cache = HistoryCache::default();
        cache.capture(copy_projection(&projection), &token).unwrap();
        let checked = cache.checked_blocks;
        cache.capture(copy_projection(&projection), &token).unwrap();
        prop_assert_eq!(cache.checked_blocks, checked);

        let mut changed = copy_projection(&projection);
        Arc::make_mut(&mut changed.blocks[0].children)[0].lines =
            vec![Line::raw(format!("{body}\u{1b}"))].into();
        let actual = cache.capture(copy_projection(&changed), &token).unwrap();
        let fresh = HistoryCache::default().capture(changed, &token).unwrap();
        prop_assert_eq!(actual.blocks, fresh.blocks);
        projection.blocks[0].card = Some((Style::default(), padding));
        prop_assert!(matches!(cache.capture(projection, &token),
            Err(Error::InvalidOutput(_))));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn cancelled_prefix_resumes_and_mutation_checks_again(
        body in "[a-z 中]{1,80}",
        count in 16usize..128,
        cancel_at in 1usize..15,
    ) {
        let projection = random_history(&body, count);
        let mut cache = cancellable_cache(cancel_at);
        let token = CancellationToken::new();
        prop_assert!(matches!(
            cache.capture(copy_projection(&projection), &token),
            Err(Error::Cancelled)
        ));
        prop_assert!(cache.entries.is_empty());
        prop_assert_eq!(cache.partials.len(), 1);
        prop_assert_eq!(
            cache.partials.values().next().unwrap().checked, cancel_at
        );
        prop_assert_eq!(cache.checked_lines, cancel_at as u64);

        // 同一受检来源恢复，结果只在全文完成后返回。
        cache.after_checked = None;
        let token = CancellationToken::new();
        let fresh = HistoryCache::default()
            .capture(copy_projection(&projection), &token).unwrap();
        let actual = cache.capture(copy_projection(&projection), &token).unwrap();
        prop_assert_eq!(&actual.blocks, &fresh.blocks);
        prop_assert_eq!(cache.checked_lines, count as u64);
        prop_assert_eq!(cache.reused_lines, cancel_at as u64);
        prop_assert!(cache.partials.is_empty());

        // 保留取消签发的Weak，再写时修改前缀，必须重新检查。
        let mut cache = cancellable_cache(cancel_at);
        let cancelled = CancellationToken::new();
        let mut changed = copy_projection(&projection);
        prop_assert!(matches!(
            cache.capture(copy_projection(&changed), &cancelled),
            Err(Error::Cancelled)
        ));
        Arc::make_mut(&mut changed.blocks[0].lines)[0] =
            Line::raw(format!("{body}\u{1b}"));
        cache.after_checked = None;
        let original = changed.blocks[0].lines.clone();
        let actual = cache.capture(copy_projection(&changed), &token).unwrap();
        let fresh = HistoryCache::default().capture(changed, &token).unwrap();
        prop_assert_eq!(actual.blocks, fresh.blocks);
        prop_assert_eq!(cache.reused_lines, 0);
        prop_assert_eq!(cache.checked_lines, (count + cancel_at) as u64);
        prop_assert!(original[0].to_string().contains('\u{1b}'), "原文保留控制字符");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn cleaning_limits_the_reusable_prefix(
        body in "[a-z 中]{1,80}",
        count in 16usize..128,
        cancel_at in 1usize..15,
        position in any::<usize>(),
    ) {
        let dirty = position % cancel_at;
        let mut projection = random_history(&body, count);
        Arc::make_mut(&mut projection.blocks[0].lines)[dirty] =
            Line::raw(format!("{body}\u{1b}"));
        let original = projection.blocks[0].lines.clone();
        let mut cache = cancellable_cache(cancel_at);
        prop_assert!(matches!(
            cache.capture(copy_projection(&projection), &CancellationToken::new()),
            Err(Error::Cancelled)
        ));
        prop_assert!(cache.entries.is_empty());
        let checked = cache.partials.values().next().map_or(0, |p| p.checked);
        prop_assert_eq!(checked, dirty);
        prop_assert_eq!(cache.checked_lines, cancel_at as u64);

        cache.after_checked = None;
        let token = CancellationToken::new();
        let actual = cache.capture(copy_projection(&projection), &token).unwrap();
        let fresh = HistoryCache::default()
            .capture(projection, &token).unwrap();
        prop_assert_eq!(actual.blocks, fresh.blocks);
        prop_assert_eq!(cache.reused_lines, dirty as u64);
        prop_assert_eq!(
            cache.checked_lines, (cancel_at + count - dirty) as u64
        );
        prop_assert!(cache.partials.is_empty());
        prop_assert!(original[dirty].to_string().contains('\u{1b}'), "原文保留控制字符");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4))]

    #[test]
    fn resumed_prefix_still_rejects_oversized_tail(
        body in "[a-z 中]{1,80}",
        cancel_at in 1usize..15,
        length in 8_388_609usize..8_389_000,
    ) {
        let mut projection = random_history(&body, cancel_at);
        Arc::make_mut(&mut projection.blocks[0].lines)
            .push(Line::raw("x".repeat(length)));
        let mut cache = cancellable_cache(cancel_at);
        prop_assert!(matches!(
            cache.capture(copy_projection(&projection), &CancellationToken::new()),
            Err(Error::Cancelled)
        ));
        prop_assert!(cache.entries.is_empty());
        prop_assert_eq!(
            cache.partials.values().next().unwrap().checked, cancel_at
        );

        cache.after_checked = None;
        prop_assert!(matches!(
            cache.capture(projection, &CancellationToken::new()),
            Err(Error::InvalidOutput(_))
        ));
        prop_assert!(cache.entries.is_empty());
        prop_assert!(cache.partials.is_empty());
        prop_assert_eq!(cache.reused_lines, cancel_at as u64);
        prop_assert_eq!(cache.checked_lines, cancel_at as u64);
        prop_assert_eq!(cache.retained_bytes, 0);
    }
}

#[test]
fn checked_history_reuses_prefix_and_checks_changed_tail() {
    let token = CancellationToken::new();
    let mut cache = HistoryCache::default();
    let old = history(48_800);
    let source = old.blocks[0].lines.clone();
    let first = cache.capture(old, &token).unwrap();
    assert_eq!(cache.checked_lines, 48_800);
    let mut next = history(1);
    next.blocks.insert(0, first.blocks[0].clone());
    cache.capture(next, &token).unwrap();
    assert_eq!(cache.checked_lines, 48_801);
    assert_eq!(cache.reused_lines, 48_800);
    // 原来源仍在时可复用；写时复制得到的新身份必须重新受检。
    let mut changed = source;
    Arc::make_mut(&mut changed)[0] = Line::raw("changed\u{1b}[31m");
    let mut next = history(0);
    next.blocks[0].lines = changed;
    let actual = cache.capture(next, &token).unwrap();
    assert!(!actual.blocks[0].lines[0].to_string().contains('\u{1b}'));
    assert_eq!(cache.checked_lines, 97_601);
}

#[test]
fn cancelled_history_never_installs_partial_check() {
    let token = CancellationToken::new();
    let mut cache = HistoryCache::default();
    token.cancel();
    assert!(matches!(
        cache.capture(history(100), &token),
        Err(Error::Cancelled)
    ));
    assert_eq!(cache.checked_lines, 0);
    assert_eq!(cache.retained_bytes, 0);
}

#[test]
fn cooperative_line_counter_matches_exact_wire_cost() {
    let token = CancellationToken::new();
    for text in ["中文\"\\\t\n\u{1b}", "", "a\u{0}b"] {
        let line = Line::styled(text, Style::group("ui.text"));
        assert_eq!(
            sizing::line_size_cancelled(&line, &token).unwrap(),
            sizing::line_size(&line),
        );
    }
}

#[test]
fn cache_retention_is_bounded_and_original_text_survives_cleaning() {
    let mut cache = HistoryCache::default();
    let token = CancellationToken::new();
    let mut projection = history(1);
    projection.blocks[0].lines = vec![Line::raw("original\u{1b}正文")].into();
    let original = projection.blocks[0].lines.clone();
    let output = cache.capture(projection, &token).unwrap();
    assert!(original[0].to_string().contains('\u{1b}'));
    assert!(!output.blocks[0].lines[0].to_string().contains('\u{1b}'));
    for _ in 0..100 {
        cache.capture(history(100), &token).unwrap();
    }
    assert!(cache.retained_bytes <= CACHE_BYTES);
    assert!(cache.entries.len() <= 4096);
}

#[test]
fn unchanged_sources_are_not_kept_alive_by_the_cache_itself() {
    let mut cache = HistoryCache::default();
    let token = CancellationToken::new();
    let projection = history(800);
    let weak = Arc::downgrade(&projection.blocks[0].lines);
    let document = cache.capture(projection, &token).unwrap();
    drop(document);
    assert_eq!(weak.strong_count(), 0);
    cache.capture(history(1), &token).unwrap();
    assert_eq!(cache.entries.len(), 1);
}

#[tokio::test]
async fn timeout_keeps_real_worker_slot_until_cooperative_exit() {
    let slots = Arc::new(tokio::sync::Semaphore::new(1));
    let permit = slots.clone().acquire_owned().await.unwrap();
    let token = CancellationToken::new();
    let cancelled = token.clone();
    let (started, entered) = tokio::sync::oneshot::channel();
    let (release, blocking) = std::sync::mpsc::channel();
    let mut worker = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        started.send(()).unwrap();
        blocking.recv().unwrap();
        HistoryCache::default()
            .capture(history(48_800), &cancelled)
            .map(|_| ())
    });
    entered.await.unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(5), &mut worker,)
            .await
            .is_err()
    );
    token.cancel();
    assert_eq!(slots.available_permits(), 0);
    release.send(()).unwrap();
    assert!(matches!(worker.await.unwrap(), Err(Error::Cancelled)));
    assert_eq!(slots.available_permits(), 1);
}

fn history(count: usize) -> Projection {
    Projection {
        blocks: vec![NativeBlock {
            lines: (0..count)
                .map(|i| Line::raw(format!("HISTORY_{i:05} 中文历史")))
                .collect::<Vec<_>>()
                .into(),
            ..Default::default()
        }],
        lines: vec![],
        items: vec![],
        pages: vec![],
    }
}
