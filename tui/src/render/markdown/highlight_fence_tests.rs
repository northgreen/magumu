use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

static PARSES: AtomicUsize = AtomicUsize::new(0);

async fn extracted_fences(
    sources: &[super::super::Source],
    extract: fn(&str, bool) -> Vec<Fence>,
) -> magumu_orchestration::Result<Vec<Fences>> {
    let revision = FENCE_CACHE.with(|cache| cache.borrow().release_revision);
    super::extracted_fences(sources, extract, revision).await
}

fn assert_accounting(cache: &FenceCache) {
    let heap = cache
        .entries
        .iter()
        .map(|entry| {
            entry.text.capacity()
                + 2 * std::mem::size_of::<usize>()
                + std::mem::size_of::<Vec<Fence>>()
                + entry.fences.capacity() * std::mem::size_of::<Fence>()
                + entry
                    .fences
                    .iter()
                    .map(|(body, language, _)| {
                        body.capacity() + language.capacity()
                    })
                    .sum::<usize>()
        })
        .sum::<usize>();
    let storage = std::mem::size_of::<FenceCache>()
        + cache.entries.capacity() * std::mem::size_of::<FenceEntry>();
    assert_eq!(cache.bytes(), storage + heap);
    assert!(cache.bytes() <= FENCE_BUDGET);
    assert!(cache.entries.capacity() <= FENCE_ENTRIES);
}

#[tokio::test]
async fn release_during_pre_extraction_await_prevents_reinsertion() {
    let owner = super::super::new_owner();
    let sources = [source(owner, format!("```rust\n{owner}\n"), true)];
    let (entered, waiting) = tokio::sync::oneshot::channel();
    let (resume, released) = tokio::sync::oneshot::channel();
    let preparation = async {
        // 与prepare相同，在provider/scope的第一个await前获取票据。
        let revision =
            FENCE_CACHE.with(|cache| cache.borrow().release_revision);
        entered.send(()).unwrap();
        released.await.unwrap();
        super::extracted_fences(&sources, fences, revision)
            .await
            .unwrap()
    };
    let release = async {
        waiting.await.unwrap();
        release_owner(owner);
        resume.send(()).unwrap();
    };
    let (batch, ()) = tokio::join!(preparation, release);
    assert_eq!(&*batch[0], &fences(&sources[0].text, true));
    FENCE_CACHE.with(|cache| {
        assert!(cache.borrow().get(&sources[0]).is_none());
        assert_accounting(&cache.borrow());
    });
    let next = extracted_fences(&sources, fences).await.unwrap();
    assert!(!Arc::ptr_eq(&batch[0], &next[0]));
    release_owner(owner);
}

fn counted_fences(text: &str, live: bool) -> Vec<Fence> {
    PARSES.fetch_add(1, Ordering::Relaxed);
    fences(text, live)
}

fn source(owner: u64, text: String, live: bool) -> super::super::Source {
    super::super::Source {
        owner,
        text,
        live,
        run: None,
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(16))]
    #[test]
    fn provider_replacement_reuses_fences_but_recomputes_highlights(
        name in "[a-z][a-z0-9_]{1,20}",
    ) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap()
            .block_on(tokio::task::LocalSet::new().run_until(
                check_provider_replacement(name),
            ));
    }
}

async fn check_provider_replacement(name: String) {
    use magumu_tool_presenter::syntax::INTERFACE;

    let app = composition_host::Application::new();
    app.start().await.unwrap();
    app.install::<magumu_syntax_engine::Syntax>(
        magumu_syntax_engine::SyntaxInputs {},
    )
    .await
    .unwrap();
    let root = app
        .scope_root("fence.provider.cutover", vec![INTERFACE.into()])
        .await
        .unwrap();
    let owner = super::super::new_owner();
    let text = format!("```rust\nfn {name}() {{}}\n```\n");
    let sources = [source(owner, text, false)];
    let (first_id, first) =
        prepare(&app, &root.context(), &sources).await.unwrap();
    let first_fences = FENCE_CACHE
        .with(|cache| cache.borrow().get(&sources[0]))
        .unwrap();
    let before = crate::scene::statistics::snapshot().highlight;
    let provider = app.provider(INTERFACE).await.unwrap().unwrap();
    root.close().await.unwrap();
    app.retire(provider.fiber).await.unwrap();
    app.install::<magumu_syntax_engine::Syntax>(
        magumu_syntax_engine::SyntaxInputs {},
    )
    .await
    .unwrap();
    // 提供者切换后调用方重新取得作用域；内容owner继续复用纯解析缓存。
    let root = app
        .scope_root("fence.provider.replacement", vec![INTERFACE.into()])
        .await
        .unwrap();
    let (next_id, next) =
        prepare(&app, &root.context(), &sources).await.unwrap();
    assert_ne!(first_id, next_id);
    assert_eq!(first.len(), 1);
    assert_eq!(next.len(), 1);
    assert_eq!(crate::scene::statistics::snapshot().highlight, before + 1);
    let next_fences = FENCE_CACHE
        .with(|cache| cache.borrow().get(&sources[0]))
        .unwrap();
    assert!(Arc::ptr_eq(&first_fences, &next_fences));
    release_owner(owner);
    root.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

proptest::proptest! {
    #[test]
    fn repeated_extraction_has_zero_parse_increment(
        body in "[a-zA-Z0-9 中]{1,128}",
        live in proptest::bool::ANY,
    ) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(check_repeated_extraction(body, live));
    }

    #[test]
    fn fence_cache_is_bounded_and_accounts_for_output(
        body in "[a-z 中]{1,64}",
        count in 33usize..80,
    ) {
        let mut cache = FenceCache::default();
        for owner in 0..count as u64 {
            cache.remember(FenceEntry::new(
                owner, body.clone(), false, Arc::new(Vec::new()),
            ));
            assert_accounting(&cache);
        }
        assert_eq!(cache.entries.len(), FENCE_ENTRIES);
        assert_eq!(cache.entries.front().unwrap().owner,
            count as u64 - FENCE_ENTRIES as u64);

        let large = "x".repeat(FENCE_BUDGET / 3);
        for owner in 0..8 {
            cache.remember(FenceEntry::new(
                owner,
                large.clone(),
                false,
                Arc::new(vec![(large.clone(), body.clone(), false)]),
            ));
            assert_accounting(&cache);
        }
        assert_eq!(cache.entries.len(), 1);
        assert!(cache.entries.iter().map(|entry| entry.bytes)
            .sum::<usize>() <= FENCE_BUDGET);

        let retained = cache.entries.front().unwrap().owner;
        for (text, output) in [
            ("x".repeat(FENCE_BUDGET), Vec::new()),
            (body.clone(), vec![("x".repeat(FENCE_BUDGET), body, false)]),
        ] {
            cache.remember(FenceEntry::new(
                u64::MAX, text, false, Arc::new(output),
            ));
            assert_eq!(cache.entries.len(), 1);
            assert_eq!(cache.entries.front().unwrap().owner, retained);
        }
        cache.release_owner(retained);
        assert!(cache.entries.is_empty());
        assert_accounting(&cache);
        assert_eq!(cache.bytes(), std::mem::size_of::<FenceCache>()
            + cache.entries.capacity() * std::mem::size_of::<FenceEntry>());
    }
}

async fn check_repeated_extraction(body: String, live: bool) {
    let owner = super::super::new_owner();
    let other = super::super::new_owner();
    let mut sources = vec![
        source(owner, body.clone(), live),
        source(owner, format!("```rust\n{body}\n"), live),
    ];
    let before = PARSES.load(Ordering::Relaxed);
    let first = extracted_fences(&sources, counted_fences).await.unwrap();
    assert!(first[0].is_empty());
    assert_eq!(&*first[1], &fences(&sources[1].text, live));
    assert_eq!(PARSES.load(Ordering::Relaxed) - before, 2);

    let second = extracted_fences(&sources, counted_fences).await.unwrap();
    for (first, second) in first.iter().zip(&second) {
        assert!(Arc::ptr_eq(first, second));
    }
    assert_eq!(PARSES.load(Ordering::Relaxed) - before, 2);

    sources[1].text.push_str("changed");
    extracted_fences(&sources, counted_fences).await.unwrap();
    assert_eq!(PARSES.load(Ordering::Relaxed) - before, 3);
    sources[1].live = !live;
    let changed = extracted_fences(&sources, counted_fences).await.unwrap();
    assert_eq!(&*changed[1], &fences(&sources[1].text, !live));
    assert_eq!(PARSES.load(Ordering::Relaxed) - before, 4);

    sources[1].owner = other;
    extracted_fences(&sources, counted_fences).await.unwrap();
    assert_eq!(PARSES.load(Ordering::Relaxed) - before, 5);
    release_owner(owner);
    FENCE_CACHE.with(|cache| {
        assert!(
            cache
                .borrow()
                .entries
                .iter()
                .all(|entry| entry.owner != owner)
        );
        assert!(cache.borrow().get(&sources[1]).is_some());
    });
    extracted_fences(&sources, counted_fences).await.unwrap();
    assert_eq!(PARSES.load(Ordering::Relaxed) - before, 6);
    release_owner(owner);
    release_owner(other);
}
