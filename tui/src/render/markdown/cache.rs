//! 按展开成本约束共享缓存；当前批次的超预算结果随投影租约释放
use super::*;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, OnceLock, Weak},
};
const BUDGET: usize = 8_388_608;
const MAX_ENTRIES: usize = 256;

/// Run身份只用于替换流式版本，稳定历史仍按正文共享
pub(crate) struct Source {
    pub owner: u64,
    pub text: String,
    pub live: bool,
    pub run: Option<magumu_orchestration::Id>,
}
struct Entry {
    source: Source,
    generation: u64,
    blocks: Arc<Vec<NativeBlock>>,
    bytes: usize,
    mermaid: bool,
}
#[derive(Default)]
struct Cache {
    syntax: String,
    entries: VecDeque<Arc<Entry>>,
    // 超预算项与本批被淘汰项仅由Prepared持有；全局只有弱引用
    pending: Vec<Weak<Entry>>,
    bytes: usize,
    backend: String,
    generation: u64,
}
/// 保活整个投影批次所需结果；Drop释放超预算项，淘汰不能改变历史持有的Arc
pub(crate) struct Prepared {
    _entries: Vec<Arc<Entry>>,
}
static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
fn cache() -> &'static Mutex<Cache> {
    CACHE.get_or_init(|| Mutex::new(Cache::default()))
}
pub(crate) fn release_owner(owner: u64) {
    super::highlight::release_owner(owner);
    let mut cache = cache().lock().expect("markdown cache");
    cache.entries.retain(|entry| entry.source.owner != owner);
    cache.pending.retain(|entry| {
        entry
            .upgrade()
            .is_some_and(|entry| entry.source.owner != owner)
    });
    cache.bytes = cache.entries.iter().map(|entry| entry.bytes).sum();
}
pub(crate) fn usage(owner: u64) -> (usize, usize, usize) {
    let cache = cache().lock().expect("markdown cache");
    let owned = cache
        .entries
        .iter()
        .filter(|entry| entry.source.owner == owner);
    let (entries, bytes) = owned.fold((0, 0), |(count, bytes), entry| {
        (count + 1, bytes + entry.bytes)
    });
    (entries, bytes, BUDGET)
}
impl Cache {
    fn invalidate(&mut self) {
        self.entries.clear();
        self.pending.retain(|entry| entry.strong_count() > 0);
        self.bytes = 0;
        self.generation += 1;
    }
    #[cfg(test)]
    fn find(&self, source: &str, live: bool) -> Option<Arc<Entry>> {
        self.find_owned(source, live, 0)
    }
    fn find_owned(
        &self,
        source: &str,
        live: bool,
        owner: u64,
    ) -> Option<Arc<Entry>> {
        self.entries
            .iter()
            .cloned()
            .chain(self.pending.iter().filter_map(Weak::upgrade))
            .find(|entry| {
                entry.generation == self.generation
                    && entry.source.owner == owner
                    && entry.source.live == live
                    && entry.source.text == source
            })
    }
    fn find_ready(
        &self,
        source: &str,
        live: bool,
        owner: u64,
    ) -> Option<Arc<Entry>> {
        self.find_owned(source, live, owner).or_else(|| {
            self.pending
                .iter()
                .rev()
                .filter_map(Weak::upgrade)
                .find(|entry| {
                    entry.source.owner == owner
                        && entry.source.live == live
                        && entry.source.text == source
                })
        })
    }
    fn insert(
        &mut self,
        source: Source,
        blocks: Vec<NativeBlock>,
    ) -> Arc<Entry> {
        self.insert_at(source, blocks, self.generation)
    }
    fn insert_at(
        &mut self,
        source: Source,
        blocks: Vec<NativeBlock>,
        generation: u64,
    ) -> Arc<Entry> {
        self.pending.retain(|entry| entry.strong_count() > 0);
        // 仅同一Run的旧活跃版本可被替换；前缀相同不意味着同一个流
        if let Some(run) = source.run
            && generation == self.generation
        {
            self.entries.retain(|entry| {
                !(entry.source.live
                    && entry.source.run == Some(run)
                    && entry.source.owner == source.owner)
            });
        }
        self.bytes = self.entries.iter().map(|entry| entry.bytes).sum();
        let bytes = std::mem::size_of::<Entry>()
            // Entry/blocks的Arc头、blocks Vec头和缓存索引容量预留
            + 12 * std::mem::size_of::<usize>()
            + source.text.capacity()
            + blocks.capacity() * std::mem::size_of::<NativeBlock>()
            + blocks.iter().map(block_bytes).sum::<usize>();
        let entry = Arc::new(Entry {
            generation,
            mermaid: contains_mermaid(&source.text),
            source,
            blocks: blocks.into(),
            bytes,
        });
        self.pending.push(Arc::downgrade(&entry));
        if bytes > BUDGET || generation != self.generation {
            return entry;
        }
        while self.entries.len() >= MAX_ENTRIES || self.bytes + bytes > BUDGET {
            let Some(old) = self.entries.pop_front() else {
                break;
            };
            self.bytes -= old.bytes;
        }
        self.bytes += bytes;
        self.entries.push_back(entry.clone());
        entry
    }
}
fn contains_mermaid(source: &str) -> bool {
    source
        .as_bytes()
        .windows(7)
        .any(|word| word.eq_ignore_ascii_case(b"mermaid"))
}

/// 阴性结果与完整正文版本共用已计费 Entry，不另存无界源码副本。
/// 新版本（包括跨 chunk 标记和原位编辑）在计算池扫描，避免阻塞收键。
pub(crate) async fn needs_renderer(
    sources: Vec<Source>,
) -> magumu_orchestration::Result<(Vec<Source>, bool)> {
    tokio::task::spawn_blocking(move || {
        let found = sources.iter().any(|source| {
            let existing = cache().lock().expect("markdown cache").find_owned(
                &source.text,
                source.live,
                source.owner,
            );
            existing.map_or_else(
                || contains_mermaid(&source.text),
                |entry| entry.mermaid,
            )
        });
        (sources, found)
    })
    .await
    .map_err(|error| magumu_orchestration::Error::Protocol(error.to_string()))
}
/// Arc可能与外部/其他行共享；重复计费是保守上界，不能漏掉展开后的容量
fn style_bytes(style: &Style) -> usize {
    std::mem::size_of::<Vec<String>>()
        + 2 * std::mem::size_of::<usize>()
        + style.groups.capacity() * std::mem::size_of::<String>()
        + style.groups.iter().map(String::capacity).sum::<usize>()
}
fn line_bytes(line: &Line<'_>) -> usize {
    line.spans.capacity() * std::mem::size_of::<Span<'_>>()
        + style_bytes(&line.style)
        + line
            .spans
            .iter()
            .map(|span| {
                let text = match &span.content {
                    std::borrow::Cow::Owned(text) => text.capacity(),
                    std::borrow::Cow::Borrowed(_) => 0,
                };
                text + style_bytes(&span.style)
            })
            .sum::<usize>()
}
fn lines_bytes(lines: &[Line<'_>], capacity: usize) -> usize {
    capacity * std::mem::size_of::<Line<'_>>()
        + lines.iter().map(line_bytes).sum::<usize>()
}
fn block_bytes(block: &NativeBlock) -> usize {
    let table = block.table.as_ref().map_or(0, |table| {
        std::mem::size_of::<NativeTable>()
            + lines_bytes(&table.headings, table.headings.capacity())
            + table.rows.capacity() * std::mem::size_of::<Vec<Line<'_>>>()
            + table
                .rows
                .iter()
                .map(|row| lines_bytes(row, row.capacity()))
                .sum::<usize>()
    });
    lines_bytes(&block.lines, block.lines.capacity())
        + table
        + block.card.as_ref().map_or(0, |(style, _)| style_bytes(style))
        + block.children.capacity() * std::mem::size_of::<NativeBlock>()
        + block.children.iter().map(block_bytes).sum::<usize>()
        // Vec与Arc控制块也计费，避免大量空块绕过预算
        + 3 * (std::mem::size_of::<Vec<usize>>() + 2 * std::mem::size_of::<usize>())
}
/// 等待中的新正文先安全显示原文；缓存未命中绝不在收键线程解析
pub(crate) fn ready(
    source: &str,
    live: bool,
    owner: u64,
) -> Arc<Vec<NativeBlock>> {
    if let Some(entry) = cache()
        .lock()
        .expect("markdown cache")
        .find_ready(source, live, owner)
    {
        return entry.blocks.clone();
    }
    vec![NativeBlock {
        lines: source
            .lines()
            .map(|line| Line::raw(safe(line)))
            .collect::<Vec<_>>()
            .into(),
        ..Default::default()
    }]
    .into()
}
/// 缓存拥有的展开成本不超过8MiB；超预算当前结果随Prepared租约释放
#[cfg(test)]
pub(crate) async fn prepare(
    sources: Vec<Source>,
) -> magumu_orchestration::Result<Prepared> {
    prepare_guarded(sources, None).await
}
#[cfg(test)]
pub(crate) async fn prepare_guarded(
    sources: Vec<Source>,
    preparation: Option<crate::diagram::Preparation>,
) -> magumu_orchestration::Result<Prepared> {
    prepare_syntax(sources, preparation, Arc::default()).await
}
pub(crate) async fn prepare_syntax(
    sources: Vec<Source>,
    preparation: Option<crate::diagram::Preparation>,
    syntax: super::highlight::Snapshot,
) -> magumu_orchestration::Result<Prepared> {
    let (entries, missing, generation) = plan_sources(sources);
    if missing.is_empty() {
        return Ok(Prepared { _entries: entries });
    }
    tokio::task::spawn_blocking(move || {
        super::highlight::with_snapshot(syntax, || {
            prepare_missing(entries, missing, preparation, generation)
        })
    })
    .await
    .map_err(|error| {
        magumu_orchestration::Error::Protocol(format!(
            "Markdown排版任务失败：{error}"
        ))
    })
}
/// backend绑定core提供者代次；替换后不能沿用仅正文相同的旧几何
pub(crate) async fn prepare_renderer(
    sources: Vec<Source>,
    client: Option<&crate::diagram::DiagramRendererClient>,
    backend: String,
    options: crate::diagram::Options,
    preparation: crate::diagram::Preparation,
    syntax: super::highlight::Snapshot,
) -> magumu_orchestration::Result<Prepared> {
    let generation = select_backend(backend);
    let (entries, missing, _) = plan_sources(sources);
    let texts = missing
        .iter()
        .map(|source| source.text.clone())
        .collect::<Vec<_>>();
    let fences = tokio::task::spawn_blocking(move || closed_diagrams(texts))
        .await
        .map_err(|error| {
            magumu_orchestration::Error::Protocol(error.to_string())
        })?;
    let mut diagrams = std::collections::BTreeMap::new();
    for source in fences {
        let request = crate::diagram::Request {
            source: source.clone(),
            generation,
            options: options.clone(),
        };
        let rendered = match client {
            Some(client) => client.render(request.clone()).await,
            None => Ok(crate::diagram::Reply::failed(
                &request,
                crate::diagram::Failure::Backend,
                "图表后端不可用，显示源码",
            )),
        };
        let reply = match rendered {
            Ok(reply) => crate::diagram::checked_reply(&request, reply),
            Err(_) => crate::diagram::Reply::failed(
                &request,
                crate::diagram::Failure::Backend,
                "图表组件调用失败",
            ),
        };
        diagrams.insert(source, reply);
    }
    let diagrams = Arc::new(diagrams);
    tokio::task::spawn_blocking(move || {
        let mut entries = entries;
        for source in missing {
            let blocks =
                super::highlight::with_snapshot(syntax.clone(), || {
                    render_diagrams(
                        &source.text,
                        source.live,
                        Some(diagrams.clone()),
                    )
                });
            let mut cache = cache().lock().expect("markdown cache");
            if cache.generation != generation || !preparation.accepts() {
                break;
            }
            entries.push(cache.insert(source, blocks));
        }
        Prepared { _entries: entries }
    })
    .await
    .map_err(|error| magumu_orchestration::Error::Protocol(error.to_string()))
}
pub(super) fn select_backend(backend: String) -> u64 {
    let mut cache = cache().lock().expect("markdown cache");
    if cache.backend != backend {
        cache.backend = backend;
        cache.invalidate();
    }
    cache.generation
}
pub(crate) fn select_syntax(identity: &str) {
    let mut cache = cache().lock().expect("markdown cache");
    if cache.syntax == identity {
        return;
    }
    cache.syntax = identity.into();
    cache.invalidate();
}
fn closed_diagrams(texts: Vec<String>) -> std::collections::BTreeSet<String> {
    let mut sources = std::collections::BTreeSet::new();
    for text in texts {
        let mut code = None;
        for (event, range) in Parser::new(&text).into_offset_iter() {
            match event {
                Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info)))
                    if info
                        .split_whitespace()
                        .next()
                        .is_some_and(|s| s.eq_ignore_ascii_case("mermaid")) =>
                {
                    code = Some(String::new());
                }
                Event::Text(part) => {
                    if let Some(source) = &mut code {
                        source.push_str(&part);
                    }
                }
                Event::End(TagEnd::CodeBlock) => {
                    if let Some(source) = code.take()
                        && fence_closed(&text[range])
                    {
                        sources.insert(source);
                    }
                }
                _ => {}
            }
        }
    }
    sources
}
fn plan_sources(sources: Vec<Source>) -> (Vec<Arc<Entry>>, Vec<Source>, u64) {
    let mut entries = Vec::new();
    let generation;
    let missing = {
        let mut cache = cache().lock().expect("markdown cache");
        generation = cache.generation;
        cache.pending.retain(|entry| entry.strong_count() > 0);
        sources
            .into_iter()
            .filter(|source| {
                if let Some(entry) =
                    cache.find_owned(&source.text, source.live, source.owner)
                {
                    entries.push(entry);
                    false
                } else {
                    true
                }
            })
            .collect::<Vec<_>>()
    };
    (entries, missing, generation)
}
fn prepare_missing(
    mut entries: Vec<Arc<Entry>>,
    missing: Vec<Source>,
    preparation: Option<crate::diagram::Preparation>,
    generation: u64,
) -> Prepared {
    for source in missing {
        let found = {
            let cache = cache().lock().expect("markdown cache");
            (cache.generation == generation)
                .then(|| {
                    cache.find_owned(&source.text, source.live, source.owner)
                })
                .flatten()
        };
        if let Some(entry) = found {
            entries.push(entry);
            continue;
        }
        let blocks = render_mode(&source.text, source.live);
        let mut cache = cache().lock().expect("markdown cache");
        if preparation
            .as_ref()
            .is_some_and(|current| !current.accepts())
        {
            break;
        }
        // 迟到结果仅随原批次存活，不能冒用新提供者代次进入共享缓存。
        let entry = cache.insert_at(source, blocks, generation);
        entries.push(entry);
    }
    Prepared { _entries: entries }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn owner_cleanup_releases_its_budget_without_removing_other_desktops()
    {
        let owner = new_owner();
        let other = new_owner();
        let make = |owner| Source {
            owner,
            text: "shared text".into(),
            live: false,
            run: None,
        };
        let prepared = prepare(vec![make(owner), make(other)]).await.unwrap();
        assert!(usage(owner).1 > 0);
        release_owner(owner);
        assert_eq!(usage(owner).1, 0);
        assert!(usage(other).1 > 0);
        assert_eq!(prepared._entries.len(), 2, "在途Arc租约保持正文");
        release_owner(other);
    }
    #[tokio::test]
    async fn negative_diagram_versions_detect_split_markers_and_edits() {
        let owner = new_owner();
        let make = |text: &str| Source {
            owner,
            text: text.into(),
            live: true,
            run: Some(123),
        };
        let prepared = prepare(vec![make("plain ```MeR")]).await.unwrap();
        for _ in 0..3 {
            let (_, found) =
                needs_renderer(vec![make("plain ```MeR")]).await.unwrap();
            assert!(!found);
        }
        let (_, found) = needs_renderer(vec![make("plain ```MeRMAID\nA-->B")])
            .await
            .unwrap();
        assert!(found, "跨分片与大小写变化必须重新识别");
        let (_, found) = needs_renderer(vec![make("edited ```mermaid\nA-->B")])
            .await
            .unwrap();
        assert!(found, "同 Run 原位编辑必须失效阴性版本");
        drop(prepared);
    }
    #[test]
    fn diagram_cache_owner_isolates_equal_sources_runs_and_runtime_binding_numbers()
     {
        let mut cache = Cache::default();
        for owner in [41, 42] {
            cache.insert(
                Source {
                    owner,
                    text: "same".into(),
                    live: true,
                    run: Some(1),
                },
                vec![NativeBlock {
                    lines: vec![Line::raw(format!("owner={owner}"))].into(),
                    ..Default::default()
                }],
            );
        }
        assert_eq!(cache.entries.len(), 2);
        for owner in [41, 42] {
            let entry = cache.find_owned("same", true, owner).unwrap();
            assert_eq!(
                entry.blocks[0].lines[0].spans[0].content,
                format!("owner={owner}")
            );
        }
    }
    #[test]
    fn diagram_stale_preparation_cannot_replace_newer_run_cache() {
        let current = crate::diagram::Generation::default();
        let old = crate::diagram::Preparation::new(current.clone());
        let _new = crate::diagram::Preparation::new(current);
        let stale = Source {
            owner: 9876,
            text: "old".into(),
            live: true,
            run: Some(9876),
        };
        let generation = cache().lock().unwrap().generation;
        let prepared =
            prepare_missing(Vec::new(), vec![stale], Some(old), generation);
        assert!(prepared._entries.is_empty());
        assert!(
            cache()
                .lock()
                .unwrap()
                .find_owned("old", true, 9876)
                .is_none()
        );
    }
    #[test]
    fn append_versions_are_replaced_and_expansion_is_budgeted() {
        let mut cache = Cache::default();
        let stable = "历史 **稳定正文**";
        cache.insert(
            Source {
                owner: 0,
                text: stable.into(),
                live: false,
                run: None,
            },
            render_mode(stable, false),
        );
        let shared = cache.find(stable, false).unwrap().blocks.clone();
        let mut text = format!("```rust\n{}", "let value = 42;\n".repeat(900));
        for step in 1..=330 {
            text.push_str("let appended_value = 12345;\n");
            let blocks = render_mode(&text, true);
            cache.insert(
                Source {
                    owner: 0,
                    text: text.clone(),
                    live: true,
                    run: Some(7),
                },
                blocks,
            );
            assert!(cache.bytes <= BUDGET);
            assert_eq!(
                cache
                    .entries
                    .iter()
                    .filter(|entry| entry.source.run == Some(7))
                    .count(),
                1
            );
            if [50, 100, 200, 330].contains(&step) {
                eprintln!(
                    "markdown append={step} retained_bytes={} entries={} pending_live={}",
                    cache.bytes,
                    cache.entries.len(),
                    cache
                        .pending
                        .iter()
                        .filter(|entry| entry.strong_count() > 0)
                        .count()
                );
            }
        }
        assert!(Arc::ptr_eq(
            &shared,
            &cache.find(stable, false).unwrap().blocks
        ));
        text.push_str("```\n");
        cache.insert(
            Source {
                owner: 0,
                text: text.clone(),
                live: false,
                run: Some(7),
            },
            render_mode(&text, false),
        );
        assert!(cache.entries.iter().all(|entry| !entry.source.live));
        assert_eq!(
            *cache.find(&text, false).unwrap().blocks,
            render_mode(&text, false)
        );
    }
    #[test]
    fn independent_runs_do_not_replace_each_other() {
        let mut cache = Cache::default();
        for run in [1, 2] {
            let text = format!("common prefix {run}");
            cache.insert(
                Source {
                    owner: 0,
                    text: text.clone(),
                    live: true,
                    run: Some(run),
                },
                render_mode(&text, true),
            );
        }
        assert_eq!(cache.entries.len(), 2);
    }

    #[test]
    fn expanded_budget_evicts_but_batch_lease_keeps_complete_results() {
        let mut cache = Cache::default();
        let blocks = vec![NativeBlock {
            lines: (0..1000)
                .map(|_| Line::raw("stable line"))
                .collect::<Vec<_>>()
                .into(),
            ..Default::default()
        }];
        let held = cache.insert(
            Source {
                owner: 0,
                text: "first".into(),
                live: false,
                run: None,
            },
            blocks.clone(),
        );
        for index in 0..100 {
            cache.insert(
                Source {
                    owner: 0,
                    text: format!("item-{index}"),
                    live: false,
                    run: None,
                },
                blocks.clone(),
            );
        }
        assert!(cache.bytes <= BUDGET);
        assert!(cache.entries.len() < 100, "原文很小也必须按展开容量淘汰");
        assert!(Arc::ptr_eq(
            &held.blocks,
            &cache.find("first", false).unwrap().blocks
        ));
        drop(held);
        assert!(cache.find("first", false).is_none());
    }

    #[test]
    fn oversized_result_is_shared_only_for_its_preparation_lease() {
        let mut cache = Cache::default();
        let blocks = vec![NativeBlock {
            lines: (0..100_000)
                .map(|_| Line::raw("完整超预算正文"))
                .collect::<Vec<_>>()
                .into(),
            ..Default::default()
        }];
        let held = cache.insert(
            Source {
                owner: 0,
                text: "large".into(),
                live: false,
                run: None,
            },
            blocks,
        );
        assert!(held.bytes > BUDGET);
        assert_eq!(cache.bytes, 0);
        assert!(cache.entries.is_empty());
        assert_eq!(
            cache.find("large", false).unwrap().blocks[0].lines.len(),
            100_000
        );
        drop(held);
        assert!(cache.find("large", false).is_none());
    }

    #[test]
    fn invalidation_keeps_held_batch_discoverable() {
        let mut cache = Cache::default();
        let text = "**leased markdown**";
        let held = cache.insert(
            Source {
                owner: new_owner(),
                text: text.into(),
                live: false,
                run: None,
            },
            render_mode(text, false),
        );
        cache.invalidate();
        let owner = held.source.owner;
        assert!(cache.find_owned(text, false, owner).is_none());
        assert!(Arc::ptr_eq(
            &held.blocks,
            &cache.find_ready(text, false, owner).unwrap().blocks
        ));
        assert_eq!(*held.blocks, render_mode(text, false));
        assert_eq!(cache.bytes, 0);
        drop(held);
        assert!(cache.find_ready(text, false, owner).is_none());
    }

    proptest::proptest! {
        #[test]
        fn stale_layout_is_lease_only_and_never_relabels_current_cache(
            text in "[a-zA-Z中]{1,64}",
            replacements in 1usize..8,
        ) {
            let mut cache = Cache::default();
            let generation = cache.generation;
            for _ in 0..replacements {
                cache.invalidate();
            }
            let owner = new_owner();
            let held = cache.insert_at(Source {
                owner, text: text.clone(), live: false, run: None,
            }, render_mode(&text, false), generation);
            proptest::prop_assert_eq!(held.generation, generation);
            proptest::prop_assert!(cache.entries.is_empty());
            proptest::prop_assert_eq!(cache.bytes, 0);
            proptest::prop_assert!(cache.find_owned(&text, false, owner).is_none());
            proptest::prop_assert!(cache.find_ready(&text, false, owner).is_some());
            drop(held);
            proptest::prop_assert!(cache.find_ready(&text, false, owner).is_none());
        }
    }

    #[tokio::test]
    async fn preparation_preserves_final_markdown_when_batch_exceeds_resident_budget()
     {
        let texts = (0..40)
            .map(|index| {
                format!("source-{index}\n{}", "**最终完整正文**\n".repeat(1000))
            })
            .collect::<Vec<_>>();
        let sources = texts
            .iter()
            .map(|text| Source {
                owner: 0,
                text: text.clone(),
                live: false,
                run: None,
            })
            .collect();
        let _batch = prepare(sources).await.unwrap();
        assert_eq!(_batch._entries.len(), 40);
        assert!(
            _batch
                ._entries
                .iter()
                .map(|entry| entry.bytes)
                .sum::<usize>()
                > BUDGET
        );
        assert!(cache().lock().unwrap().bytes <= BUDGET);
        for text in &texts {
            // 早期结果可能已经被缓存淘汰；仍显示完整语义样式，原文回退只用于解析失败
            assert_eq!(*ready(text, false, 0), render_mode(text, false));
        }
    }
}
