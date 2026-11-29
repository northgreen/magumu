//! 异步阶段调用语法组件，计算线程仅在本次准备期间读取拥有型结果。
use crate::{
    components::document::{DocumentLine, LineExt},
    scene::text::Line,
};
#[cfg(test)]
pub(super) use magumu_syntax_engine::configuration;
use std::{cell::RefCell, collections::BTreeMap, sync::Arc};

pub(crate) type Snapshot = Arc<BTreeMap<(String, String, bool), Vec<DocumentLine>>>;
type Cached = (
    Vec<u64>,
    String,
    (String, String, bool),
    Vec<DocumentLine>,
    usize,
);
thread_local! {
    static CURRENT: RefCell<Snapshot> = RefCell::new(Arc::default());
    static CACHE: RefCell<std::collections::VecDeque<Cached>> = const { RefCell::new(std::collections::VecDeque::new()) };
}
pub(super) fn release_owner(owner: u64) {
    CACHE.with(|slot| slot.borrow_mut().retain(|entry| !entry.0.contains(&owner)));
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
                cached_owners == owners && generation == identity && request == key
            })
            .map(|(_, _, _, lines, _)| lines.clone())
    })
}
fn remember(owners: &[u64], identity: &str, key: (String, String, bool), lines: &[DocumentLine]) {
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
                        * std::mem::size_of::<crate::components::document::DocumentSpan>()
                    + line
                        .spans
                        .iter()
                        .map(|span| span.text.capacity() + style_bytes(&span.style))
                        .sum::<usize>()
            })
            .sum::<usize>();
    if bytes > 1_048_576 {
        return;
    }
    CACHE.with(|slot| {
        let mut cache = slot.borrow_mut();
        cache.push_back((owners.to_vec(), identity.into(), key, lines.to_vec(), bytes));
        while cache.len() > 32 || cache.iter().map(|entry| entry.4).sum::<usize>() > 1_048_576 {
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
pub(super) fn with_snapshot<T>(snapshot: Snapshot, work: impl FnOnce() -> T) -> T {
    struct Restore(Snapshot);
    impl Drop for Restore {
        fn drop(&mut self) {
            CURRENT.with(|slot| *slot.borrow_mut() = self.0.clone());
        }
    }
    let previous = CURRENT.with(|slot| std::mem::replace(&mut *slot.borrow_mut(), snapshot));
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
) -> magumu_agent::Result<(String, Snapshot)> {
    use magumu_tool_presenter::syntax::{INTERFACE, Request, SyntaxClient};
    let provider = application.provider(INTERFACE).await.map_err(foreign)?;
    let owners: Vec<_> = sources
        .iter()
        .map(|source| source.owner)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let identity = format!("{}/{provider:?}", application.instance_id());
    if provider.is_none() {
        return Ok((identity, Arc::default()));
    }
    let scope = application
        .scope_in(parent, "ui.syntax.prepare", vec![INTERFACE.into()])
        .await
        .map_err(foreign)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(foreign)?;
        let client = SyntaxClient::new(object, scope.context()).map_err(foreign)?;
        let mut results = BTreeMap::new();
        let documents = sources
            .iter()
            .map(|source| (source.text.clone(), source.live))
            .collect();
        let requests = tokio::task::spawn_blocking(move || fences(documents))
            .await
            .map_err(foreign)?;
        for (source, language, live) in requests {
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
            if application.provider(INTERFACE).await.map_err(foreign)? != provider {
                return Err(magumu_agent::Error::Protocol(
                    "语法提供者已替换，拒绝迟到结果".into(),
                ));
            }
            remember(&owners, &identity, key.clone(), &lines);
            results.insert(key, lines);
        }
        if application.provider(INTERFACE).await.map_err(foreign)? != provider {
            return Err(magumu_agent::Error::Protocol(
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
fn fences(sources: Vec<(String, bool)>) -> Vec<(String, String, bool)> {
    use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};
    let mut output = Vec::new();
    for (text, streaming) in sources {
        let mut block = None;
        for (event, range) in Parser::new(&text).into_offset_iter() {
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
    }
    output
}
fn foreign(error: impl std::fmt::Display) -> magumu_agent::Error {
    magumu_agent::Error::Protocol(format!("语法组件：{error}"))
}
