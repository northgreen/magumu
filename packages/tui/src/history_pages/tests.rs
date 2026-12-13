//! 缓存准入、引用退休及明确错误的定向回归。
use super::accounting::reservation;
use super::cache::{BodyChunk, Metadata, Page};
use super::requests::Key;
use super::*;
use magumu_session_api::history::{
    BodyCursor, BodyField, BodyPage, FrozenView, HistoryError, HistoryScope,
    MessageMetadata, MetadataWindow, PageBudget,
};
use magumu_session_api::{ProjectIdentity, SourcePart, SourceRef};

pub(super) fn view() -> FrozenView {
    FrozenView {
        scope: HistoryScope {
            project: "test".into(),
            session: 0,
        },
        durable_waterline: 7,
        binding: vec![1, 2, 3],
    }
}

pub(super) fn limits() -> Limits {
    Limits {
        metadata_bytes: 65_536,
        body_bytes: 16_384,
        max_inflight: 2,
    }
}

pub(super) fn budget() -> PageBudget {
    PageBudget {
        items: 2,
        bytes: 512,
    }
}

pub(super) fn metadata(ordinal: u64, message: u64) -> MessageMetadata {
    MessageMetadata {
        presentation: None,
        source: SourceRef {
            project: ProjectIdentity { id: "test".into() },
            session: Default::default(),
            message,
            part: SourcePart::Message,
            call: None,
            digest: message,
        },
        ordinal,
        entity_version: 1,
        created_at: 1,
    }
}

pub(super) fn window(ordinal: u64, message: u64) -> Page {
    let item = metadata(ordinal, message);
    let bytes = serde_json::to_vec(&item).expect("编码测试来源").len();
    Page::Metadata(Metadata::Window(MetadataWindow {
        items: vec![item],
        bytes,
        continuation: None,
    }))
}

pub(super) fn body(message: u64, position: BodyPosition) -> Request {
    Request::Body { message, position }
}

pub(super) fn chunk(message: u64, bytes: Vec<u8>) -> Page {
    Page::Body(BodyChunk {
        message,
        start: BodyPosition::start(),
        page: BodyPage { bytes, next: None },
    })
}

pub(super) fn pending(
    cache: &mut HistoryPages,
    request: Request,
    visible: bool,
) -> Job {
    match cache.request(request, budget(), visible).expect("准入请求") {
        RequestState::Pending { job: Some(job), .. } => *job,
        state => panic!("预期首次等待，实际为 {state:?}"),
    }
}

pub(super) fn finish(cache: &mut HistoryPages, job: Job, page: Page) -> PageId {
    let id = job.id;
    assert_eq!(
        cache
            .complete(Completion {
                id,
                binding: job.binding,
                page: Ok(page),
            })
            .expect("接纳页面"),
        Completed::Ready(id)
    );
    id
}

#[test]
fn zero_limits_and_invalid_budgets_are_explicit() {
    for config in [
        Limits {
            metadata_bytes: 0,
            ..limits()
        },
        Limits {
            body_bytes: 0,
            ..limits()
        },
        Limits {
            max_inflight: 0,
            ..limits()
        },
    ] {
        assert!(matches!(
            HistoryPages::new(config, 1, view()),
            Err(Error::InvalidLimits)
        ));
    }
    let mut cache = HistoryPages::new(limits(), 1, view()).unwrap();
    for budget in [
        PageBudget { items: 0, bytes: 1 },
        PageBudget { items: 1, bytes: 0 },
        PageBudget {
            items: usize::MAX,
            bytes: usize::MAX,
        },
    ] {
        assert!(matches!(
            cache.request(Request::tail(), budget, false),
            Err(Error::InvalidBudget)
        ));
    }
    assert_eq!(cache.usage().inflight, 0);
}

#[test]
fn duplicate_requests_share_inflight_reservation() {
    let config = Limits {
        max_inflight: 1,
        ..limits()
    };
    let mut cache = HistoryPages::new(config, 1, view()).unwrap();
    let job = pending(&mut cache, Request::tail(), true);
    let before = cache.usage();
    assert!(
        matches!(cache.request(Request::tail(), budget(), true).unwrap(),
        RequestState::Pending { id, job: None } if id == job.id)
    );
    assert_eq!(cache.usage(), before);
    assert!(matches!(
        cache.request(body(9, BodyPosition::start()), budget(), true,),
        Err(Error::InflightLimit)
    ));
    assert!(cache.cancel(job.id));
    assert_eq!(
        cache
            .complete(Completion {
                id: job.id,
                binding: job.binding,
                page: Ok(window(0, 9)),
            })
            .unwrap(),
        Completed::Stale
    );
    assert_eq!(cache.usage().inflight, 0);
}

#[test]
fn pinned_inflight_bytes_are_reserved_before_fetch() {
    let request = body(9, BodyPosition::start());
    let reserved = reservation(&view(), &request, budget()).unwrap();
    let config = Limits {
        body_bytes: reserved * 2 - 1,
        ..limits()
    };
    let mut cache = HistoryPages::new(config, 1, view()).unwrap();
    let job = pending(&mut cache, request, true);
    assert_eq!(cache.usage().body_bytes, reserved);
    assert!(matches!(
        cache.request(body(10, BodyPosition::start()), budget(), true,),
        Err(Error::PinnedLimit {
            area: Area::Body,
            ..
        })
    ));
    assert_eq!(cache.usage().inflight, 1);
    assert!(cache.cancel(job.id));
    assert_eq!(cache.usage().body_bytes, 0);
}

#[test]
fn visible_page_survives_rejection_then_unpinned_page_is_evicted() {
    let request = body(9, BodyPosition::start());
    let reserved = reservation(&view(), &request, budget()).unwrap();
    let mut bytes = Vec::with_capacity(4096);
    bytes.push(b'a');
    let page = chunk(9, bytes);
    let Page::Body(ref value) = page else {
        unreachable!()
    };
    let charge = Store::charge(value);
    let config = Limits {
        body_bytes: reserved + charge - 1,
        ..limits()
    };
    let mut cache = HistoryPages::new(config, 1, view()).unwrap();
    let job = pending(&mut cache, request, true);
    let id = finish(&mut cache, job, page);
    assert!(matches!(
        cache.request(body(10, BodyPosition::start()), budget(), true,),
        Err(Error::PinnedLimit {
            area: Area::Body,
            ..
        })
    ));
    assert!(cache.body_position(id).is_ok());
    cache.set_visible(&[]).unwrap();
    let next = pending(&mut cache, body(10, BodyPosition::start()), true);
    assert!(matches!(cache.body_position(id), Err(Error::MissingPage)));
    finish(&mut cache, next, chunk(10, vec![b'b']));
    assert!(cache.usage().body_bytes <= config.body_bytes);
}

#[test]
fn actual_body_capacity_is_charged_and_oversized_result_is_released() {
    let config = limits();
    let mut cache = HistoryPages::new(config, 1, view()).unwrap();
    let job = pending(&mut cache, body(9, BodyPosition::start()), true);
    let mut bytes = Vec::with_capacity(config.body_bytes + 1);
    bytes.push(b'a');
    assert!(matches!(
        cache.complete(Completion {
            id: job.id,
            binding: job.binding,
            page: Ok(chunk(9, bytes)),
        }),
        Err(Error::BudgetExceeded {
            area: Area::Body,
            ..
        })
    ));
    assert_eq!(cache.usage().body_bytes, 0);
    assert_eq!(cache.usage().inflight, 0);
}

#[test]
fn metadata_vector_capacity_obeys_the_same_limit() {
    let config = limits();
    let mut cache = HistoryPages::new(config, 1, view()).unwrap();
    let job = pending(&mut cache, Request::tail(), true);
    let capacity =
        config.metadata_bytes / std::mem::size_of::<MessageMetadata>() + 1;
    let mut items = Vec::with_capacity(capacity);
    items.push(metadata(0, 9));
    let page = Page::Metadata(Metadata::Window(MetadataWindow {
        items,
        bytes: 1,
        continuation: None,
    }));
    assert!(matches!(
        cache.complete(Completion {
            id: job.id,
            binding: job.binding,
            page: Ok(page),
        }),
        Err(Error::BudgetExceeded {
            area: Area::Metadata,
            ..
        })
    ));
    assert_eq!(cache.usage().metadata_pages, 0);
    assert_eq!(cache.usage().inflight, 0);
}

#[test]
fn retired_and_rebound_generations_drop_late_completions() {
    let mut cache = HistoryPages::new(limits(), 1, view()).unwrap();
    let old = pending(&mut cache, Request::tail(), true);
    cache.rebind(2, view()).unwrap();
    let baseline = cache.usage();
    let current = pending(&mut cache, Request::tail(), true);
    let reserved = cache.usage();
    assert_eq!(
        cache
            .complete(Completion {
                id: old.id,
                binding: old.binding,
                page: Ok(window(0, 9)),
            })
            .unwrap(),
        Completed::Stale
    );
    assert_eq!(cache.usage(), reserved);
    finish(&mut cache, current, window(0, 9));
    let late = pending(&mut cache, body(9, BodyPosition::start()), true);
    cache.retire();
    assert_eq!(cache.usage(), Usage::default());
    assert_eq!(
        cache
            .complete(Completion {
                id: late.id,
                binding: late.binding,
                page: Ok(chunk(9, vec![b'a'])),
            })
            .unwrap(),
        Completed::Stale
    );
    assert_eq!(cache.usage(), Usage::default());
    assert!(baseline.metadata_bytes > 0);
    assert!(matches!(
        cache.request(Request::tail(), budget(), false),
        Err(Error::Retired)
    ));
}

#[test]
fn failed_page_releases_reservation_and_preserves_error_type() {
    let mut cache = HistoryPages::new(limits(), 1, view()).unwrap();
    let job = pending(&mut cache, Request::tail(), false);
    assert!(matches!(
        cache.complete(Completion {
            id: job.id,
            binding: job.binding,
            page: Err(Error::History(HistoryError::Busy)),
        }),
        Err(Error::History(HistoryError::Busy))
    ));
    assert_eq!(cache.usage().inflight, 0);
}

#[test]
fn store_key_uses_exact_ticket_and_retains_original_direction() {
    let mut store = Store::default();
    let a = PageId {
        generation: 1,
        sequence: 1,
    };
    let b = PageId {
        generation: 1,
        sequence: 2,
    };
    let Page::Metadata(first) = window(41, 9) else {
        unreachable!()
    };
    let Page::Metadata(second) = window(41, 10) else {
        unreachable!()
    };
    store.insert(a, Key::Window(Some(42), true), first, false);
    store.insert(b, Key::Directory(Some(40)), second, false);
    assert_eq!(store.key(a), Some(Key::Window(Some(42), true)));
    assert_eq!(store.key(b), Some(Key::Directory(Some(40))));
    assert_eq!(store.key(PageId { generation: 2, ..a }), None);
}

#[test]
fn body_next_reports_offset_overflow_even_at_terminal_page() {
    for next in [
        None,
        Some(BodyCursor {
            view: view(),
            message: 9,
            field: BodyField::Content,
            next_chunk: 2,
        }),
    ] {
        let chunk = BodyChunk {
            message: 9,
            start: BodyPosition {
                cursor: None,
                offset: u64::MAX,
            },
            page: BodyPage {
                bytes: vec![b'a'],
                next,
            },
        };
        assert!(matches!(chunk.next(), Err(Error::OffsetOverflow)));
    }
}
