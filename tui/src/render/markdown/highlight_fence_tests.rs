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

#[derive(serde::Serialize)]
struct FenceSample {
    source_bytes: usize,
    cold_us: u128,
    hot_us: u128,
    cold_parses: usize,
    hot_parses: usize,
}

fn benchmark_source(owner: u64) -> super::super::Source {
    let line = format!("let 文本_{owner} = \"中文🦀 e\u{301} λ\";\n");
    let text = format!("```rust\n{}```\n", line.repeat(700));
    assert!((16 * 1024..=64 * 1024).contains(&text.len()));
    source(owner, text, false)
}

fn assert_fence_sample(
    sources: &[super::super::Source],
    cold: &[Fences],
    hot: &[Fences],
    sample: &FenceSample,
) {
    assert_eq!(cold.len(), sources.len());
    assert_eq!(cold, hot);
    for ((cold, hot), source) in cold.iter().zip(hot).zip(sources) {
        assert!(!cold.is_empty());
        assert_eq!(&**cold, &fences(&source.text, source.live));
        assert!(Arc::ptr_eq(cold, hot));
    }
    assert_eq!(sample.cold_parses, sources.len());
    assert_eq!(sample.hot_parses, 0);
    FENCE_CACHE.with(|cache| assert_accounting(&cache.borrow()));
}

fn assert_owner_released(owner: u64) {
    release_owner(owner);
    FENCE_CACHE.with(|cache| {
        let cache = cache.borrow();
        assert!(cache.entries.iter().all(|entry| entry.owner != owner));
        assert_accounting(&cache);
    });
}

async fn measure_fence_sample() -> FenceSample {
    use std::time::Instant;

    let owner = super::super::new_owner();
    let sources = [benchmark_source(owner)];
    FENCE_CACHE.with(|cache| {
        assert!(cache.borrow().get(&sources[0]).is_none());
    });
    let before = PARSES.load(Ordering::Relaxed);
    let start = Instant::now();
    let cold = extracted_fences(&sources, counted_fences).await.unwrap();
    let cold_us = start.elapsed().as_micros();
    let after_cold = PARSES.load(Ordering::Relaxed);
    let start = Instant::now();
    let hot = extracted_fences(&sources, counted_fences).await.unwrap();
    let hot_us = start.elapsed().as_micros();
    let after_hot = PARSES.load(Ordering::Relaxed);
    let sample = FenceSample {
        source_bytes: sources[0].text.len(),
        cold_us,
        hot_us,
        cold_parses: after_cold - before,
        hot_parses: after_hot - after_cold,
    };
    assert_fence_sample(&sources, &cold, &hot, &sample);
    drop((cold, hot));
    assert_owner_released(owner);
    sample
}

fn nearest_rank_us(mut values: Vec<u128>, percentile: usize) -> u128 {
    assert!(!values.is_empty());
    assert!((1..=100).contains(&percentile));
    values.sort_unstable();
    let rank = (values.len() * percentile).div_ceil(100);
    values[rank - 1]
}

fn fence_summary(samples: &[FenceSample]) -> serde_json::Value {
    let cold = samples.iter().map(|sample| sample.cold_us).collect();
    let hot = samples.iter().map(|sample| sample.hot_us).collect();
    serde_json::json!({
        "scope": "pure_fence_extraction_cache_ab",
        "samples": samples.len(),
        "clock": "Instant_monotonic_microseconds",
        "percentile_method": "nearest_rank",
        "cold_p50_us": nearest_rank_us(cold, 50),
        "cold_p95_us": nearest_rank_us(
            samples.iter().map(|sample| sample.cold_us).collect(), 95
        ),
        "hot_p50_us": nearest_rank_us(hot, 50),
        "hot_p95_us": nearest_rank_us(
            samples.iter().map(|sample| sample.hot_us).collect(), 95
        ),
        "cold_includes": "cache_miss_clone_blocking_dispatch_parse_insert",
        "excludes": ["full_syntax_highlighting", "os_cold_cache"],
    })
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "显式30样本性能测量"]
async fn fence_extraction_cache_ab_30_samples() {
    // 用精确测试名、--ignored、--test-threads=1单独运行。
    // PARSES为进程级计数；纯围栏缓存A/B，非完整高亮或OS冷缓存。
    // 每轮独立owner和正文；冷调用后立即热调用，计时外做断言与释放。
    let mut samples = Vec::with_capacity(30);
    for _ in 0..30 {
        samples.push(measure_fence_sample().await);
    }
    // 汇总和可选文件I/O留在测试主线程，均在采样结束之后。
    let summary = fence_summary(&samples);
    eprintln!("{summary}");
    let Some(path) = std::env::var_os("MAGUMU_FENCE_SAMPLE") else {
        return;
    };
    // 环境变量值是JSON输出路径，仅限此忽略测试。
    let report = serde_json::json!({
        "summary": summary,
        "samples": samples,
    });
    let json = serde_json::to_vec_pretty(&report).unwrap();
    std::fs::write(path, json).expect("write MAGUMU_FENCE_SAMPLE JSON");
}
