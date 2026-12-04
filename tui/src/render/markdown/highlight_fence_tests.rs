use super::*;
use std::{cell::Cell, rc::Rc, sync::Mutex};

// 生产提取入口接收函数指针；用唯一源码标记路由到各用例的独立计数。
static PARSE_COUNTS: Mutex<BTreeMap<u64, usize>> = Mutex::new(BTreeMap::new());

struct ParseCounter(u64);
impl ParseCounter {
    fn new() -> Self {
        let id = super::super::new_owner();
        assert!(PARSE_COUNTS.lock().unwrap().insert(id, 0).is_none());
        Self(id)
    }

    fn source(&self, text: impl std::fmt::Display) -> String {
        format!("<!--parse:{}-->\n{text}", self.0)
    }

    fn count(&self) -> usize {
        PARSE_COUNTS.lock().unwrap()[&self.0]
    }
}
impl Drop for ParseCounter {
    fn drop(&mut self) {
        PARSE_COUNTS.lock().unwrap().remove(&self.0);
    }
}

#[derive(composition_host::Component)]
struct ObservedSyntax {
    #[input]
    calls: Rc<Cell<usize>>,
    #[input]
    syntax: Rc<magumu_syntax_engine::Syntax>,
}
#[composition_compat::component_interface(
    namespace = "ui",
    name = "syntax",
    version = 1,
    portable
)]
impl ObservedSyntax {
    pub async fn highlight(
        &self,
        request: magumu_tool_presenter::syntax::Request,
    ) -> composition_compat::Result<Vec<DocumentLine>> {
        self.calls.set(self.calls.get() + 1);
        self.syntax.highlight(request).await
    }
}

async fn extracted_fences(
    sources: &[super::super::Source],
    extract: fn(&str, bool) -> Vec<Fence>,
) -> magumu_orchestration::Result<Vec<Fences>> {
    let revision = FENCE_CACHE.with(|cache| cache.borrow().release_revision);
    let compute =
        composition_host::compute::ComputePool::new(1, 2, 2, 67_108_864)
            .unwrap();
    super::extracted_fences(&compute, sources, extract, revision).await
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
        let compute =
            composition_host::compute::ComputePool::new(1, 2, 2, 67_108_864)
                .unwrap();
        super::extracted_fences(&compute, &sources, fences, revision)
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
    let id: u64 = text
        .strip_prefix("<!--parse:")
        .unwrap()
        .split_once("-->\n")
        .unwrap()
        .0
        .parse()
        .unwrap();
    *PARSE_COUNTS.lock().unwrap().get_mut(&id).unwrap() += 1;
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
    fn parse_counts_are_case_local_under_concurrent_extraction(
        body in "[a-zA-Z0-9 中]{1,128}",
        left in 1usize..8,
        right in 1usize..8,
    ) {
        let first = ParseCounter::new();
        let second = ParseCounter::new();
        let first_source = first.source(&body);
        let second_source = second.source(&body);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for _ in 0..left {
                    counted_fences(&first_source, false);
                }
            });
            scope.spawn(|| {
                for _ in 0..right {
                    counted_fences(&second_source, false);
                }
            });
        });
        assert_eq!(first.count(), left);
        assert_eq!(second.count(), right);
    }

    #[test]
    fn shared_compute_queue_cancellation_and_stale_candidates(
        body in "[a-zA-Z0-9 中]{1,128}",
        live in proptest::bool::ANY,
        cancel_waiter in proptest::bool::ANY,
    ) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap()
            .block_on(check_shared_compute_queue(body, live, cancel_waiter));
    }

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

async fn check_shared_compute_queue(
    body: String,
    live: bool,
    cancel_waiter: bool,
) {
    use std::{future::Future, task::Poll};
    let pool = composition_host::compute::ComputePool::new(1, 2, 2, 1_048_576)
        .unwrap();
    let (entered, started) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let worker = pool.clone();
    let active = tokio::spawn(async move {
        worker
            .run(1, move || {
                entered.send(()).unwrap();
                wait.recv().unwrap();
            })
            .await
            .unwrap();
    });
    started.await.unwrap();
    let owner = super::super::new_owner();
    let sources = [source(owner, format!("```rust\n{body}\n```\n"), live)];
    let revision = FENCE_CACHE.with(|cache| cache.borrow().release_revision);
    let mut candidate =
        Box::pin(super::extracted_fences(&pool, &sources, fences, revision));
    std::future::poll_fn(|cx| {
        assert!(candidate.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    assert_eq!(pool.status().active, 1);
    assert_eq!(pool.status().waiting, 1);
    release_owner(owner);
    if cancel_waiter {
        drop(candidate);
        assert_eq!(pool.status().waiting, 0);
        assert_eq!(pool.status().active, 1);
        release.send(()).unwrap();
    } else {
        release.send(()).unwrap();
        let result = candidate.await.unwrap();
        assert_eq!(&*result[0], &fences(&sources[0].text, live));
    }
    active.await.unwrap();
    pool.close().await.unwrap();
    assert_eq!(pool.status().active, 0);
    assert_eq!(pool.status().waiting, 0);
    FENCE_CACHE.with(|cache| {
        assert!(cache.borrow().get(&sources[0]).is_none());
    });
}

async fn check_provider_replacement(name: String) {
    use magumu_tool_presenter::syntax::{INTERFACE, Request, SyntaxClient};

    let app = composition_host::Application::new();
    app.start().await.unwrap();
    let old_calls = Rc::new(Cell::new(0));
    let new_calls = Rc::new(Cell::new(0));
    app.install::<ObservedSyntax>(ObservedSyntaxInputs {
        calls: old_calls.clone(),
        syntax: Rc::default(),
    })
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
    assert_eq!(old_calls.get(), 1);
    assert_eq!(new_calls.get(), 0);
    let old_object = root.require(INTERFACE).await.unwrap();
    let provider = app.provider(INTERFACE).await.unwrap().unwrap();
    root.close().await.unwrap();
    app.retire(provider.fiber).await.unwrap();
    app.install::<ObservedSyntax>(ObservedSyntaxInputs {
        calls: new_calls.clone(),
        syntax: Rc::default(),
    })
    .await
    .unwrap();
    // 提供者切换后调用方重新取得作用域；内容owner继续复用纯解析缓存。
    let root = app
        .scope_root("fence.provider.replacement", vec![INTERFACE.into()])
        .await
        .unwrap();
    let stale = SyntaxClient::new(old_object, root.context()).unwrap();
    assert!(
        stale
            .highlight(Request {
                source: format!("fn {name}() {{}}\n"),
                language: "rust".into(),
                live: false,
            })
            .await
            .is_err()
    );
    assert_eq!(old_calls.get(), 1);
    assert_eq!(new_calls.get(), 0);
    let (next_id, next) =
        prepare(&app, &root.context(), &sources).await.unwrap();
    assert_ne!(first_id, next_id);
    assert_eq!(first.len(), 1);
    assert_eq!(next.len(), 1);
    assert_eq!(old_calls.get(), 1);
    assert_eq!(new_calls.get(), 1);
    assert_eq!(
        first.keys().collect::<Vec<_>>(),
        next.keys().collect::<Vec<_>>()
    );
    assert_eq!(
        serde_json::to_value(first.values().next().unwrap()).unwrap(),
        serde_json::to_value(next.values().next().unwrap()).unwrap(),
    );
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
    let parses = ParseCounter::new();
    let owner = super::super::new_owner();
    let other = super::super::new_owner();
    let mut sources = vec![
        source(owner, parses.source(&body), live),
        source(owner, parses.source(format!("```rust\n{body}\n")), live),
    ];
    let first = extracted_fences(&sources, counted_fences).await.unwrap();
    assert!(first[0].is_empty());
    assert_eq!(&*first[1], &fences(&sources[1].text, live));
    assert_eq!(parses.count(), 2);

    let second = extracted_fences(&sources, counted_fences).await.unwrap();
    for (first, second) in first.iter().zip(&second) {
        assert!(Arc::ptr_eq(first, second));
    }
    assert_eq!(parses.count(), 2);

    sources[1].text.push_str("changed");
    extracted_fences(&sources, counted_fences).await.unwrap();
    assert_eq!(parses.count(), 3);
    sources[1].live = !live;
    let changed = extracted_fences(&sources, counted_fences).await.unwrap();
    assert_eq!(&*changed[1], &fences(&sources[1].text, !live));
    assert_eq!(parses.count(), 4);

    sources[1].owner = other;
    extracted_fences(&sources, counted_fences).await.unwrap();
    assert_eq!(parses.count(), 5);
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
    assert_eq!(parses.count(), 6);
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
    let parses = ParseCounter::new();
    let mut source = benchmark_source(owner);
    source.text = parses.source(source.text);
    let sources = [source];
    FENCE_CACHE.with(|cache| {
        assert!(cache.borrow().get(&sources[0]).is_none());
    });
    let before = parses.count();
    let start = Instant::now();
    let cold = extracted_fences(&sources, counted_fences).await.unwrap();
    let cold_us = start.elapsed().as_micros();
    let after_cold = parses.count();
    let start = Instant::now();
    let hot = extracted_fences(&sources, counted_fences).await.unwrap();
    let hot_us = start.elapsed().as_micros();
    let after_hot = parses.count();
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
    // 解析计数归本样本所有；纯围栏缓存A/B，非完整高亮或OS冷缓存。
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
