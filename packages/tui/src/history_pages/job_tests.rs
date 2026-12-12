//! 通过注入 Provider 执行真实 Job，覆盖查询分派与有限正文读取。
use super::tests::{body, budget, limits, pending, view};
use super::*;
use futures_util::FutureExt;
use magumu_session_api::LocalFuture;
use magumu_session_api::history::*;
use std::{cell::RefCell, rc::Rc};

#[derive(Default)]
struct Calls {
    latest: usize,
    directory: usize,
    windows: Vec<(Option<u64>, bool)>,
    reads: Vec<(u64, usize)>,
}

#[derive(Default)]
struct PagedProvider {
    calls: Rc<RefCell<Calls>>,
    invalid_next: bool,
}

fn ready<T: 'static>(value: Result<T, Error>) -> LocalFuture<Result<T, Error>> {
    Box::pin(std::future::ready(value))
}

fn item(ordinal: u64) -> (Vec<MessageMetadata>, usize) {
    let metadata = super::tests::metadata(ordinal, 42);
    let bytes = serde_json::to_vec(&metadata).unwrap().len();
    (vec![metadata], bytes)
}

impl Provider for PagedProvider {
    fn latest(
        &self,
        scope: HistoryScope,
    ) -> LocalFuture<Result<FrozenView, Error>> {
        assert_eq!(scope, view().scope);
        self.calls.borrow_mut().latest += 1;
        ready(Ok(view()))
    }

    fn directory(
        &self,
        frozen: FrozenView,
        cursor: Option<MetadataCursor>,
        page_budget: PageBudget,
    ) -> LocalFuture<Result<MetadataPage, Error>> {
        assert_eq!(frozen, view());
        assert!(page_budget.items > 0);
        self.calls.borrow_mut().directory += 1;
        let ordinal = cursor.map_or(0, |cursor| {
            assert_eq!(cursor.view, frozen);
            cursor.after_ordinal + 1
        });
        let (items, bytes) = item(ordinal);
        ready(Ok(MetadataPage {
            items,
            bytes,
            next: Some(MetadataCursor {
                view: frozen,
                after_ordinal: ordinal,
            }),
        }))
    }

    fn window(
        &self,
        frozen: FrozenView,
        anchor: Option<u64>,
        backwards: bool,
        page_budget: PageBudget,
    ) -> LocalFuture<Result<MetadataWindow, Error>> {
        assert_eq!(frozen, view());
        assert!(page_budget.items > 0);
        self.calls.borrow_mut().windows.push((anchor, backwards));
        let ordinal = match anchor {
            Some(ordinal) if backwards => ordinal.saturating_sub(1),
            Some(ordinal) => ordinal + 1,
            None if backwards => 1_000_000,
            None => 0,
        };
        let (items, bytes) = item(ordinal);
        ready(Ok(MetadataWindow {
            items,
            bytes,
            continuation: Some(ordinal),
        }))
    }

    fn read(
        &self,
        frozen: FrozenView,
        message: u64,
        cursor: Option<BodyCursor>,
        page_budget: PageBudget,
    ) -> LocalFuture<Result<BodyPage, Error>> {
        assert_eq!(frozen, view());
        if message != 42 {
            return ready(Err(Error::History(HistoryError::MissingSource)));
        }
        let chunk = cursor.map_or(0, |cursor| {
            assert_eq!(cursor.view, frozen);
            assert_eq!(cursor.message, message);
            assert_eq!(cursor.field, BodyField::Content);
            cursor.next_chunk
        });
        const CHUNK_BYTES: usize = 64;
        const MESSAGE_BYTES: u64 = 64 * 1024 * 1024;
        let offset = chunk * CHUNK_BYTES as u64;
        if offset >= MESSAGE_BYTES {
            return ready(Err(Error::History(HistoryError::InvalidCursor)));
        }
        let length = page_budget
            .bytes
            .min(page_budget.items * CHUNK_BYTES)
            .min((MESSAGE_BYTES - offset) as usize);
        let next_chunk = if self.invalid_next {
            chunk
        } else {
            chunk + length as u64 / CHUNK_BYTES as u64
        };
        self.calls.borrow_mut().reads.push((chunk, length));
        ready(Ok(BodyPage {
            bytes: vec![b'x'; length],
            next: (offset + (length as u64) < MESSAGE_BYTES).then_some(
                BodyCursor {
                    view: frozen,
                    message,
                    field: BodyField::Content,
                    next_chunk,
                },
            ),
        }))
    }
}

fn execute(
    cache: &mut HistoryPages,
    job: Job,
    provider: &dyn Provider,
) -> PageId {
    let id = job.identity().2;
    let completion = job
        .execute(provider)
        .now_or_never()
        .expect("注入 Provider 的有限读取立即就绪");
    assert_eq!(cache.complete(completion).unwrap(), Completed::Ready(id));
    id
}

#[test]
fn jobs_dispatch_directory_and_indexed_tail_without_scanning() {
    let provider = PagedProvider::default();
    let frozen = provider
        .latest(view().scope)
        .now_or_never()
        .unwrap()
        .unwrap();
    let mut cache = HistoryPages::new(limits(), 9, frozen).unwrap();
    let tail = pending(&mut cache, Request::tail(), true);
    let tail = execute(&mut cache, tail, &provider);
    assert_eq!(cache.metadata(tail).unwrap()[0].ordinal, 1_000_000);
    assert!(matches!(
        cache.continuation(tail).unwrap(),
        Some(Request::Window {
            anchor: Some(1_000_000),
            backwards: true
        },)
    ));
    let previous = cache.adjacent(tail, true).unwrap().unwrap();
    let previous = pending(&mut cache, previous, true);
    let previous = execute(&mut cache, previous, &provider);
    assert_eq!(cache.metadata(previous).unwrap()[0].ordinal, 999_999);
    let directory =
        pending(&mut cache, Request::Directory { after: None }, false);
    let directory = execute(&mut cache, directory, &provider);
    let continuation = cache.continuation(directory).unwrap().unwrap();
    let following = pending(&mut cache, continuation, false);
    execute(&mut cache, following, &provider);
    let calls = provider.calls.borrow();
    assert_eq!(calls.latest, 1);
    assert_eq!(calls.directory, 2);
    assert_eq!(calls.windows, vec![(None, true), (Some(1_000_000), true)]);
    assert!(calls.reads.is_empty());
}

#[test]
fn huge_message_uses_independent_content_chunks_with_bounded_retention() {
    let provider = PagedProvider::default();
    let config = limits();
    let mut cache = HistoryPages::new(config, 1, view()).unwrap();
    let mut position = BodyPosition::start();
    for _ in 0..128 {
        let job = pending(&mut cache, body(42, position), true);
        let id = execute(&mut cache, job, &provider);
        position = cache.next_body_position(id).unwrap().unwrap();
        cache.set_visible(&[id]).unwrap();
        let usage = cache.usage();
        assert!(usage.body_bytes <= config.body_bytes);
        assert!(usage.metadata_bytes <= config.metadata_bytes);
        assert_eq!(usage.inflight, 0);
    }
    let before = cache.usage();
    assert!(before.body_pages < 128);
    let calls = provider.calls.borrow();
    assert_eq!(calls.reads.len(), 128);
    assert!(calls.reads.iter().all(|(_, bytes)| *bytes == 128));
    assert_eq!(position.offset(), 128 * 128);
    cache.retire();
    assert_eq!(cache.usage(), Usage::default());
}

#[test]
fn executed_job_keeps_source_anchor_and_reuses_known_body_start() {
    let provider = PagedProvider::default();
    let mut cache = HistoryPages::new(limits(), 1, view()).unwrap();
    let job = pending(&mut cache, Request::tail(), true);
    let directory = execute(&mut cache, job, &provider);
    let job = pending(&mut cache, body(42, BodyPosition::start()), true);
    let first = execute(&mut cache, job, &provider);
    let source = cache.slice(directory, first).unwrap();
    let anchor = source.anchor(10, 3).unwrap();
    let original = source.position();
    let next = source.next_position().unwrap().unwrap();
    let job = pending(&mut cache, body(42, next), true);
    let next = execute(&mut cache, job, &provider);
    assert_eq!(cache.slice(directory, next).unwrap().body_offset, 128);
    assert!(
        matches!(cache.request(body(42, original), budget(), true).unwrap(),
        RequestState::Ready(id) if id == first)
    );
    assert_eq!(
        cache
            .slice(directory, first)
            .unwrap()
            .anchor(10, 3)
            .unwrap(),
        anchor
    );
    assert_eq!(provider.calls.borrow().reads.len(), 2);
}

#[test]
fn executed_late_result_releases_without_changing_current_generation() {
    let provider = PagedProvider::default();
    let mut cache = HistoryPages::new(limits(), 1, view()).unwrap();
    let job = pending(&mut cache, body(42, BodyPosition::start()), true);
    let completion = job.execute(&provider).now_or_never().unwrap();
    cache.rebind(2, view()).unwrap();
    let before = cache.usage();
    assert_eq!(cache.complete(completion).unwrap(), Completed::Stale);
    assert_eq!(cache.usage(), before);
}

#[test]
fn malformed_continuation_and_missing_source_keep_explicit_errors() {
    let provider = PagedProvider {
        invalid_next: true,
        ..Default::default()
    };
    let mut cache = HistoryPages::new(limits(), 1, view()).unwrap();
    let job = pending(&mut cache, body(42, BodyPosition::start()), true);
    let completion = job.execute(&provider).now_or_never().unwrap();
    assert!(matches!(
        cache.complete(completion),
        Err(Error::InvalidPage)
    ));
    let job = pending(&mut cache, body(99, BodyPosition::start()), true);
    let completion = job.execute(&provider).now_or_never().unwrap();
    assert!(matches!(
        cache.complete(completion),
        Err(Error::History(HistoryError::MissingSource))
    ));
    assert_eq!(cache.usage().body_bytes, 0);
    assert_eq!(cache.usage().inflight, 0);
}

#[test]
fn directory_pages_evict_unpinned_entries_within_metadata_limit() {
    let provider = PagedProvider::default();
    let config = Limits {
        metadata_bytes: 4096,
        ..limits()
    };
    let mut cache = HistoryPages::new(config, 1, view()).unwrap();
    let mut first = None;
    for after in 0..64 {
        let request = Request::Directory { after: Some(after) };
        let job = pending(&mut cache, request, true);
        let id = execute(&mut cache, job, &provider);
        first.get_or_insert(id);
        cache.set_visible(&[id]).unwrap();
        assert!(cache.usage().metadata_bytes <= config.metadata_bytes);
        assert_eq!(cache.metadata(id).unwrap()[0].ordinal, after + 1);
    }
    assert!(matches!(
        cache.metadata(first.unwrap()),
        Err(Error::MissingPage)
    ));
    assert!(cache.usage().metadata_pages < 64);
    assert_eq!(provider.calls.borrow().directory, 64);
}

#[test]
fn source_slice_reports_offset_overflow_for_anchor_and_continuation() {
    let metadata = super::tests::metadata(1, 42);
    let next = BodyCursor {
        view: view(),
        message: 42,
        field: BodyField::Content,
        next_chunk: 2,
    };
    let source = SourceSlice {
        metadata: &metadata,
        bytes: b"x",
        cursor: None,
        next: Some(&next),
        body_offset: u64::MAX,
    };
    assert!(matches!(source.anchor(1, 0), Err(Error::OffsetOverflow)));
    assert!(matches!(source.next_position(), Err(Error::OffsetOverflow)));
}

#[test]
fn foreign_body_position_is_rejected_before_reserving_bytes() {
    let mut cache = HistoryPages::new(limits(), 1, view()).unwrap();
    let before = cache.usage();
    let mut foreign = view();
    foreign.binding.push(99);
    let position = BodyPosition {
        cursor: Some(BodyCursor {
            view: foreign,
            message: 42,
            field: BodyField::Content,
            next_chunk: 1,
        }),
        offset: 64,
    };
    assert!(matches!(
        cache.request(body(42, position), budget(), true),
        Err(Error::InvalidPosition)
    ));
    assert_eq!(cache.usage(), before);
}

#[test]
fn invalid_visible_set_preserves_previous_pins_and_reservations() {
    let mut cache = HistoryPages::new(limits(), 1, view()).unwrap();
    let job = pending(&mut cache, Request::tail(), true);
    let before = cache.usage();
    let unknown = PageId {
        generation: job.id.generation + 1,
        ..job.id
    };
    assert!(matches!(
        cache.set_visible(&[unknown]),
        Err(Error::MissingPage)
    ));
    assert_eq!(cache.usage(), before);
    let page = super::tests::window(0, 42);
    let id = super::tests::finish(&mut cache, job, page);
    assert_eq!(cache.metadata.pinned_bytes(), cache.metadata.bytes());
    cache.set_visible(&[]).unwrap();
    assert_eq!(cache.metadata.pinned_bytes(), 0);
    assert!(cache.metadata(id).is_ok());
}
