//! 受检历史必须复用实际不可变来源，同时拒绝修改及取消的候选。
use super::*;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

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
