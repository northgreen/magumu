//! 异步阶段调用语法组件，计算线程仅在本次准备期间读取拥有型结果。
use crate::{
    components::document::{DocumentLine, LineExt},
    scene::text::Line,
};
use composition_compat::ExportObject;
#[cfg(test)]
pub(super) use magumu_syntax_engine::configuration;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

type Fence = (String, String, bool);
type Fences = Arc<Vec<Fence>>;
const FENCE_BUDGET: usize = 1_048_576;
const FENCE_ENTRIES: usize = 32;

struct FenceEntry {
    owner: u64,
    text: String,
    live: bool,
    fences: Fences,
    bytes: usize,
}
struct FenceCache {
    entries: VecDeque<FenceEntry>,
    release_revision: u64,
}
impl Default for FenceCache {
    fn default() -> Self {
        Self {
            entries: VecDeque::with_capacity(FENCE_ENTRIES),
            release_revision: 0,
        }
    }
}
impl FenceCache {
    fn bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.entries.capacity() * std::mem::size_of::<FenceEntry>()
            + self.entries.iter().map(|entry| entry.bytes).sum::<usize>()
    }

    fn get(&self, source: &super::Source) -> Option<Fences> {
        self.entries
            .iter()
            .find(|entry| {
                entry.owner == source.owner
                    && entry.text == source.text
                    && entry.live == source.live
            })
            .map(|entry| entry.fences.clone())
    }

    fn remember(&mut self, entry: FenceEntry) {
        let storage = std::mem::size_of::<Self>()
            + self.entries.capacity() * std::mem::size_of::<FenceEntry>();
        if storage + entry.bytes > FENCE_BUDGET {
            return;
        }
        self.entries.retain(|old| {
            old.owner != entry.owner
                || old.text != entry.text
                || old.live != entry.live
        });
        while self.entries.len() >= FENCE_ENTRIES
            || self.bytes() + entry.bytes > FENCE_BUDGET
        {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }

    fn release_owner(&mut self, owner: u64) {
        self.entries.retain(|entry| entry.owner != owner);
        self.release_revision = self.release_revision.wrapping_add(1);
    }
}
impl FenceEntry {
    fn new(owner: u64, text: String, live: bool, fences: Fences) -> Self {
        let bytes = text.capacity()
            + 2 * std::mem::size_of::<usize>()
            + std::mem::size_of::<Vec<Fence>>()
            + fences.capacity() * std::mem::size_of::<Fence>()
            + fences
                .iter()
                .map(|(body, language, _)| {
                    body.capacity() + language.capacity()
                })
                .sum::<usize>();
        Self {
            owner,
            text,
            live,
            fences,
            bytes,
        }
    }
}

// 计算池仅提取纯围栏数据，core租约仍在原LocalSet逐次复核。
async fn extracted_fences(
    compute: &composition_host::compute::ComputePool,
    sources: &[super::Source],
    extract: fn(&str, bool) -> Vec<Fence>,
    release_revision: u64,
) -> magumu_session_api::Result<Vec<Fences>> {
    let mut results = Vec::with_capacity(sources.len());
    let mut missing = Vec::new();
    for (index, source) in sources.iter().enumerate() {
        let hit = FENCE_CACHE.with(|cache| cache.borrow().get(source));
        if hit.is_none() {
            missing.push((
                index,
                source.owner,
                source.text.clone(),
                source.live,
            ));
        }
        results.push(hit);
    }
    if missing.is_empty() {
        return Ok(results.into_iter().map(Option::unwrap).collect());
    }
    let bytes = missing.iter().fold(
        missing.capacity() * std::mem::size_of::<(usize, u64, String, bool)>(),
        |bytes, (_, _, text, _)| bytes.saturating_add(text.capacity()),
    );
    let parsed = compute
        .run(bytes, move || {
            missing
                .into_iter()
                .map(|(index, owner, text, live)| {
                    let fences = Arc::new(extract(&text, live));
                    (index, FenceEntry::new(owner, text, live, fences))
                })
                .collect::<Vec<_>>()
        })
        .await
        .map_err(foreign)?;
    for (index, entry) in parsed {
        results[index] = Some(entry.fences.clone());
        FENCE_CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            // await期间发生释放时，结果只供本批使用，避免重建已释放的项。
            if cache.release_revision == release_revision {
                cache.remember(entry);
            }
        });
    }
    Ok(results.into_iter().map(Option::unwrap).collect())
}

pub(crate) type Snapshot =
    Arc<BTreeMap<(String, String, bool), Vec<DocumentLine>>>;
type Cached = (
    Vec<u64>,
    String,
    (String, String, bool),
    Vec<DocumentLine>,
    usize,
);
thread_local! {
    static FENCE_CACHE: RefCell<FenceCache> =
        RefCell::new(FenceCache::default());
    static CURRENT: RefCell<Snapshot> = RefCell::new(Arc::default());
    static CACHE: RefCell<VecDeque<Cached>> = const {
        RefCell::new(VecDeque::new())
    };
}
pub(super) fn release_owner(owner: u64) {
    FENCE_CACHE.with(|cache| cache.borrow_mut().release_owner(owner));
    CACHE.with(|slot| {
        slot.borrow_mut().retain(|entry| !entry.0.contains(&owner))
    });
}
fn cached(
    owners: &[u64],
    identity: &str,
    key: &(String, String, bool),
) -> Option<Vec<DocumentLine>> {
    CACHE.with(|slot| {
        slot.borrow()
            .iter()
            .find(|(cached_owners, generation, request, _, _)| {
                cached_owners == owners
                    && generation == identity
                    && request == key
            })
            .map(|(_, _, _, lines, _)| lines.clone())
    })
}
fn remember(
    owners: &[u64],
    identity: &str,
    key: (String, String, bool),
    lines: &[DocumentLine],
) {
    let bytes = std::mem::size_of::<Cached>()
        + std::mem::size_of_val(owners)
        + identity.len()
        + key.0.capacity()
        + key.1.capacity()
        + lines
            .iter()
            .map(|line| {
                std::mem::size_of::<DocumentLine>()
                    + style_bytes(&line.style)
                    + line.alignment.as_ref().map_or(0, String::capacity)
                    + line.spans.capacity()
                        * std::mem::size_of::<
                            crate::components::document::DocumentSpan,
                        >()
                    + line
                        .spans
                        .iter()
                        .map(|span| {
                            span.text.capacity() + style_bytes(&span.style)
                        })
                        .sum::<usize>()
            })
            .sum::<usize>();
    if bytes > 1_048_576 {
        return;
    }
    CACHE.with(|slot| {
        let mut cache = slot.borrow_mut();
        cache.push_back((
            owners.to_vec(),
            identity.into(),
            key,
            lines.to_vec(),
            bytes,
        ));
        while cache.len() > 32
            || cache.iter().map(|entry| entry.4).sum::<usize>() > 1_048_576
        {
            cache.pop_front();
        }
    });
}
fn style_bytes(style: &crate::components::document::DocumentStyle) -> usize {
    style.groups.capacity() * std::mem::size_of::<String>()
        + style.groups.iter().map(String::capacity).sum::<usize>()
        + style.foreground.as_ref().map_or(0, String::capacity)
        + style.background.as_ref().map_or(0, String::capacity)
}
pub(super) fn with_snapshot<T>(
    snapshot: Snapshot,
    work: impl FnOnce() -> T,
) -> T {
    struct Restore(Snapshot);
    impl Drop for Restore {
        fn drop(&mut self) {
            CURRENT.with(|slot| *slot.borrow_mut() = self.0.clone());
        }
    }
    let previous = CURRENT
        .with(|slot| std::mem::replace(&mut *slot.borrow_mut(), snapshot));
    let _restore = Restore(previous);
    work()
}
fn native(lines: Vec<DocumentLine>) -> Vec<Line<'static>> {
    lines
        .into_iter()
        .map(|line| line.native().expect("语法结果已校验"))
        .collect()
}
fn read(source: &str, name: &str, live: bool) -> Vec<Line<'static>> {
    let found = CURRENT.with(|slot| {
        slot.borrow()
            .get(&(source.into(), name.into(), live))
            .cloned()
    });
    match found {
        Some(lines) => native(lines),
        None => native(magumu_tool_presenter::highlight_code(source, name)),
    }
}
pub(super) fn code(source: &str, name: &str) -> Vec<Line<'static>> {
    read(source, name, false)
}
pub(super) fn stream(source: &str, name: &str) -> Vec<Line<'static>> {
    read(source, name, true)
}

pub(crate) async fn prepare(
    application: &composition_host::Application,
    parent: &composition_compat::GuestContext,
    sources: &[super::Source],
) -> magumu_session_api::Result<(String, Snapshot)> {
    let release_revision =
        FENCE_CACHE.with(|cache| cache.borrow().release_revision);
    use magumu_tool_presenter::syntax::{
        INTERFACE, MAX_SOURCE_BYTES, Request, SyntaxClient,
    };
    application
        .interfaces()
        .declare_contract(magumu_tool_presenter::syntax::Syntax::contract())
        .map_err(foreign)?;
    let provider = application.provider(INTERFACE).await.map_err(foreign)?;
    let identity = format!("{}/{provider:?}", application.instance_id());
    // During startup the official syntax provider can appear while a frame is
    // being prepared. With no provider to call, leave the frame on plain text.
    if provider.is_none() {
        return Ok((identity, Arc::default()));
    }
    let owners: Vec<_> = sources
        .iter()
        .map(|source| source.owner)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let scope = application
        .scope_in_with_requirements(
            parent,
            "ui.syntax.prepare",
            vec![composition_compat::Requirement::optional(
                INTERFACE.to_owned(),
            )],
        )
        .await
        .map_err(foreign)?;
    let result = async {
        let object = scope
            .context()
            .require_optional_object(INTERFACE)
            .await
            .map_err(foreign)?;
        if application.provider(INTERFACE).await.map_err(foreign)? != provider {
            return Err(magumu_session_api::Error::Protocol(
                "语法提供者已替换，拒绝迟到依赖".into(),
            ));
        }
        let Some(object) = object else {
            return Ok(Arc::default());
        };
        let client =
            SyntaxClient::new(object, scope.context()).map_err(foreign)?;
        let mut results = BTreeMap::new();
        let requests = extracted_fences(
            &application.compute(),
            sources,
            fences,
            release_revision,
        )
        .await?;
        for (source, language, live) in
            requests.iter().flat_map(|batch| batch.iter())
        {
            let live = *live;
            // 解析预算外的单块留给完整纯文本回退，避免跨 ABI 传输超限正文。
            if source.len() > MAX_SOURCE_BYTES {
                continue;
            }
            let key = (source.clone(), language.clone(), live);
            if let Some(lines) = cached(&owners, &identity, &key) {
                results.insert(key, lines);
                continue;
            }
            let request = Request {
                source: source.clone(),
                language: language.clone(),
                live,
            };
            let lines = client.highlight(request).await.map_err(foreign)?;
            crate::scene::statistics::highlight();
            for line in &lines {
                line.clone().native().map_err(foreign)?;
            }
            if application.provider(INTERFACE).await.map_err(foreign)?
                != provider
            {
                return Err(magumu_session_api::Error::Protocol(
                    "语法提供者已替换，拒绝迟到结果".into(),
                ));
            }
            remember(&owners, &identity, key.clone(), &lines);
            results.insert(key, lines);
        }
        if application.provider(INTERFACE).await.map_err(foreign)? != provider {
            return Err(magumu_session_api::Error::Protocol(
                "语法提供者已替换，拒绝迟到快照".into(),
            ));
        }
        Ok(Arc::new(results))
    }
    .await;
    let closed = scope.close().await.map_err(foreign);
    let snapshot = result?;
    closed?;
    Ok((identity, snapshot))
}
fn fences(text: &str, streaming: bool) -> Vec<Fence> {
    use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};
    let mut output = Vec::new();
    let mut block = None;
    for (event, range) in Parser::new(text).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(name))) => {
                block = Some((String::new(), name.into_string()));
            }
            Event::Text(text) => {
                if let Some((body, _)) = &mut block {
                    body.push_str(&text);
                }
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some((body, name)) = block.take()
                    && name != "mermaid"
                {
                    let live = streaming && !super::fence_closed(&text[range]);
                    output.push((body, name, live));
                }
            }
            _ => {}
        }
    }
    output
}
fn foreign(error: impl std::fmt::Display) -> magumu_session_api::Error {
    magumu_session_api::Error::Protocol(format!("语法组件：{error}"))
}

#[cfg(test)]
#[path = "highlight_fence_tests.rs"]
mod fence_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use magumu_tool_presenter::syntax::{INTERFACE, MAX_SOURCE_BYTES, Request};

    fn chinese_source(bytes: usize) -> String {
        let mut source = String::from("fn main() {}\n");
        let line = "// 中文源文\n";
        source.push_str(&line.repeat((bytes - source.len() - 1) / line.len()));
        source.push_str(&" ".repeat(bytes - source.len() - 1));
        source.push('\n');
        assert_eq!(source.len(), bytes);
        source
    }

    #[test]
    fn syntax_admission_uses_utf8_bytes_inclusively() {
        for bytes in
            [MAX_SOURCE_BYTES - 1, MAX_SOURCE_BYTES, MAX_SOURCE_BYTES + 1]
        {
            let request = Request {
                source: chinese_source(bytes),
                language: "rust".into(),
                live: false,
            };
            assert!(request.source.chars().count() < bytes);
            if bytes <= MAX_SOURCE_BYTES {
                request.validate().unwrap();
            } else {
                assert!(matches!(
                    request.validate(),
                    Err(composition_compat::Error::InvalidOperation(_))
                ));
            }
        }
    }

    #[tokio::test]
    async fn optional_syntax_missing_appearing_and_withdrawn_preserves_source()
    {
        tokio::task::LocalSet::new()
            .run_until(async {
                let app = composition_host::Application::new();
                app.start().await.unwrap();
                let root = app
                    .scope_root("optional-syntax-test", vec![])
                    .await
                    .unwrap();
                let owner = super::super::new_owner();
                let sources = [super::super::Source {
                    owner,
                    text: "```rust\nfn main() {}\n```\n".into(),
                    live: false,
                    run: None,
                }];
                let (missing_identity, missing) =
                    prepare(&app, &root.context(), &sources).await.unwrap();
                assert!(missing.is_empty());
                let syntax = app
                    .install::<magumu_syntax_engine::Syntax>(
                        magumu_syntax_engine::SyntaxInputs {},
                    )
                    .await
                    .unwrap();
                let (present_identity, present) =
                    prepare(&app, &root.context(), &sources).await.unwrap();
                assert_ne!(missing_identity, present_identity);
                assert!(present.contains_key(&(
                    "fn main() {}\n".into(),
                    "rust".into(),
                    false
                )));
                syntax.retire().await.unwrap();
                let (withdrawn_identity, withdrawn) =
                    prepare(&app, &root.context(), &sources).await.unwrap();
                assert_eq!(missing_identity, withdrawn_identity);
                assert!(withdrawn.is_empty());
                assert_source_mapping(
                    withdrawn,
                    &sources[0].text,
                    "fn main() {}\n",
                    false,
                );
                release_owner(owner);
                root.close().await.unwrap();
                app.shutdown().await.unwrap();
                assert_eq!(app.executor().live_endpoints(), 0);
            })
            .await;
    }

    #[tokio::test]
    async fn prepare_skips_oversized_fences_and_preserves_full_source_mapping()
    {
        tokio::task::LocalSet::new()
            .run_until(check_prepare_source_budget())
            .await;
    }

    async fn check_prepare_source_budget() {
        let application = composition_host::Application::new();
        application.start().await.unwrap();
        // 正式实现会拒绝超限请求；prepare 必须在调用客户端前完成分流。
        application
            .install::<magumu_syntax_engine::Syntax>(
                magumu_syntax_engine::SyntaxInputs {},
            )
            .await
            .unwrap();
        let root = application
            .scope_root("syntax-budget-test", vec![INTERFACE.into()])
            .await
            .unwrap();
        for bytes in [
            MAX_SOURCE_BYTES - 1,
            MAX_SOURCE_BYTES,
            MAX_SOURCE_BYTES + 1,
            composition_native::codec::MAX_STRING_BYTES + 1,
        ] {
            for live in [false, true] {
                let source = chinese_source(bytes);
                let text = format!(
                    "```rust\n{source}{}",
                    if live { "" } else { "```\n" }
                );
                let owner = super::super::new_owner();
                let sources = [
                    super::super::Source {
                        owner,
                        text: text.clone(),
                        live,
                        run: None,
                    },
                    super::super::Source {
                        owner,
                        text: "```rust\nfn small() {}\n```\n".into(),
                        live: false,
                        run: None,
                    },
                ];
                let (_, snapshot) =
                    prepare(&application, &root.context(), &sources)
                        .await
                        .unwrap();
                assert!(snapshot.contains_key(&(
                    "fn small() {}\n".into(),
                    "rust".into(),
                    false
                )));
                let highlighted =
                    snapshot.get(&(source.clone(), "rust".into(), live));
                assert_eq!(highlighted.is_some(), bytes <= MAX_SOURCE_BYTES);
                if let Some(lines) = highlighted {
                    assert!(lines.iter().flat_map(|line| &line.spans).any(
                        |span| {
                            span.style
                                .groups
                                .iter()
                                .any(|group| group == "syntax.keyword")
                        }
                    ));
                }
                assert_source_mapping(snapshot, &text, &source, live);
                release_owner(owner);
            }
        }
        root.close().await.unwrap();
        application.shutdown().await.unwrap();
    }

    fn assert_source_mapping(
        snapshot: Snapshot,
        text: &str,
        source: &str,
        live: bool,
    ) {
        let blocks =
            with_snapshot(snapshot, || super::super::render_mode(text, live));
        let lines: Vec<_> = blocks
            .iter()
            .flat_map(|block| block.source_lines())
            .filter(|line| line.raw_source.is_some())
            .collect();
        assert_eq!(lines.len(), source.lines().count());
        let mut offset = "```rust\n".len();
        for (line, expected) in lines.iter().zip(source.lines()) {
            let raw = line.raw_source.as_ref().unwrap();
            assert_eq!(line.to_string(), expected);
            assert_eq!(raw.range, offset..offset + expected.len());
            assert_eq!(&raw.text[raw.range.clone()], expected);
            offset += expected.len() + 1;
        }
        assert_eq!(offset, "```rust\n".len() + source.len());
    }
}
