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
    pub text: String,
    pub live: bool,
    pub run: Option<next_agent::Id>,
}
struct Entry {
    source: Source,
    blocks: Arc<Vec<NativeBlock>>,
    bytes: usize,
}
#[derive(Default)]
struct Cache {
    entries: VecDeque<Arc<Entry>>,
    // 超预算项与本批被淘汰项仅由Prepared持有；全局只有弱引用
    pending: Vec<Weak<Entry>>,
    bytes: usize,
}
pub(crate) struct Prepared {
    _entries: Vec<Arc<Entry>>,
}
static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
fn cache() -> &'static Mutex<Cache> {
    CACHE.get_or_init(|| Mutex::new(Cache::default()))
}
impl Cache {
    fn find(&self, source: &str, live: bool) -> Option<Arc<Entry>> {
        self.entries
            .iter()
            .cloned()
            .chain(self.pending.iter().filter_map(Weak::upgrade))
            .find(|entry| entry.source.live == live && entry.source.text == source)
    }
    fn insert(&mut self, source: Source, blocks: Vec<NativeBlock>) -> Arc<Entry> {
        self.pending.retain(|entry| entry.strong_count() > 0);
        // 仅同一Run的旧活跃版本可被替换；前缀相同不意味着同一个流
        if let Some(run) = source.run {
            self.entries
                .retain(|entry| !(entry.source.live && entry.source.run == Some(run)));
        }
        self.bytes = self.entries.iter().map(|entry| entry.bytes).sum();
        let bytes = std::mem::size_of::<Entry>()
            // Entry/blocks的Arc头、blocks Vec头和缓存索引容量预留
            + 12 * std::mem::size_of::<usize>()
            + source.text.capacity()
            + blocks.capacity() * std::mem::size_of::<NativeBlock>()
            + blocks.iter().map(block_bytes).sum::<usize>();
        let entry = Arc::new(Entry {
            source,
            blocks: blocks.into(),
            bytes,
        });
        self.pending.push(Arc::downgrade(&entry));
        if bytes > BUDGET {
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
    capacity * std::mem::size_of::<Line<'_>>() + lines.iter().map(line_bytes).sum::<usize>()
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
pub(crate) fn ready(source: &str, live: bool) -> Arc<Vec<NativeBlock>> {
    if let Some(entry) = cache().lock().expect("markdown cache").find(source, live) {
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
pub(crate) async fn prepare(sources: Vec<Source>) -> next_agent::Result<Prepared> {
    let (entries, missing) = plan_sources(sources);
    if missing.is_empty() {
        return Ok(Prepared { _entries: entries });
    }
    tokio::task::spawn_blocking(move || prepare_missing(entries, missing))
        .await
        .map_err(|error| next_agent::Error::Protocol(format!("Markdown排版任务失败：{error}")))
}
fn plan_sources(sources: Vec<Source>) -> (Vec<Arc<Entry>>, Vec<Source>) {
    let mut entries = Vec::new();
    let missing = {
        let mut cache = cache().lock().expect("markdown cache");
        cache.pending.retain(|entry| entry.strong_count() > 0);
        sources
            .into_iter()
            .filter(|source| {
                if let Some(entry) = cache.find(&source.text, source.live) {
                    entries.push(entry);
                    false
                } else {
                    true
                }
            })
            .collect::<Vec<_>>()
    };
    (entries, missing)
}
fn prepare_missing(mut entries: Vec<Arc<Entry>>, missing: Vec<Source>) -> Prepared {
    for source in missing {
        let found = cache()
            .lock()
            .expect("markdown cache")
            .find(&source.text, source.live);
        if let Some(entry) = found {
            entries.push(entry);
            continue;
        }
        let blocks = render_mode(&source.text, source.live);
        let entry = cache()
            .lock()
            .expect("markdown cache")
            .insert(source, blocks);
        entries.push(entry);
    }
    Prepared { _entries: entries }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn append_versions_are_replaced_and_expansion_is_budgeted() {
        let mut cache = Cache::default();
        let stable = "历史 **稳定正文**";
        cache.insert(
            Source {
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
                text: "first".into(),
                live: false,
                run: None,
            },
            blocks.clone(),
        );
        for index in 0..100 {
            cache.insert(
                Source {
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

    #[tokio::test]
    async fn preparation_preserves_final_markdown_when_batch_exceeds_resident_budget() {
        let texts = (0..40)
            .map(|index| format!("source-{index}\n{}", "**最终完整正文**\n".repeat(1000)))
            .collect::<Vec<_>>();
        let sources = texts
            .iter()
            .map(|text| Source {
                text: text.clone(),
                live: false,
                run: None,
            })
            .collect();
        let _batch = prepare(sources).await.unwrap();
        for text in &texts {
            // 早期结果可能已经被缓存淘汰，仍须显示完整语义样式而非原文回退
            assert_eq!(*ready(text, false), render_mode(text, false));
        }
    }
}
