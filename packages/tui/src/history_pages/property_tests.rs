//! 页面变化中的来源身份及容量不变量。
use super::cache::{BodyChunk, Page};
use super::tests::{body, budget, finish, limits, metadata, view};
use super::*;
use magumu_session_api::history::{BodyCursor, BodyField, BodyPage};
use proptest::prelude::*;

proptest! {
    #[test]
    fn source_anchor_survives_different_page_starts(
        chars in prop::collection::vec(
            prop::sample::select(vec!['a', '中', '🙂', 'é']), 1..64,
        ),
        selected in any::<usize>(),
        earlier in any::<usize>(),
        screen_row in any::<u16>(),
        message in any::<u64>(),
        ordinal in any::<u64>(),
    ) {
        let text: String = chars.into_iter().collect();
        let offsets: Vec<usize> = text.char_indices().map(|(at, _)| at)
            .chain(std::iter::once(text.len())).collect();
        let index = selected % offsets.len();
        let target = offsets[index];
        let start = offsets[earlier % (index + 1)];
        let original = metadata(ordinal, message);
        let mut shifted = original.clone();
        shifted.ordinal = ordinal.wrapping_add(1);
        let cursor = BodyCursor {
            view: view(), message, field: BodyField::Content, next_chunk: 4,
        };
        let full = SourceSlice {
            metadata: &original, bytes: text.as_bytes(), cursor: None,
            next: None, body_offset: 0,
        };
        let local = SourceSlice {
            metadata: &shifted, bytes: &text.as_bytes()[start..],
            cursor: (start > 0).then_some(&cursor), next: None,
            body_offset: start as u64,
        };
        let first = full.anchor(target, screen_row).unwrap();
        let second = local.anchor(target - start, screen_row).unwrap();
        prop_assert_eq!(&first, &second);
        prop_assert_eq!(second.body_offset, target as u64);
        prop_assert_eq!(second.source.message, message);
        prop_assert!(matches!(Request::around(&second), Request::Window {
            anchor, backwards: false,
        } if anchor == shifted.ordinal.checked_sub(1)),
            "辅助 ordinal 应沿窗口索引 seek");
    }

    #[test]
    fn random_page_requests_keep_both_byte_limits(
        operations in prop::collection::vec(
            (any::<u8>(), 1usize..4096, any::<bool>()), 1..80,
        ),
    ) {
        let config = limits();
        let mut cache = HistoryPages::new(config, 7, view()).unwrap();
        for (message, capacity, visible) in operations {
            cache.set_visible(&[]).unwrap();
            let request = body(message as u64, BodyPosition::start());
            match cache.request(request, budget(), visible).unwrap() {
                RequestState::Ready(id) => {
                    prop_assert!(cache.body_position(id).is_ok());
                }
                RequestState::Pending { job: Some(job), .. } => {
                    let mut bytes = Vec::with_capacity(capacity);
                    bytes.push(b'x');
                    let page = super::tests::chunk(message as u64, bytes);
                    finish(&mut cache, *job, page);
                }
                RequestState::Pending { job: None, .. } => {
                    prop_assert!(false, "同步完成后应已解除在途登记");
                }
            }
            let usage = cache.usage();
            prop_assert!(usage.metadata_bytes <= config.metadata_bytes);
            prop_assert!(usage.body_bytes <= config.body_bytes);
            prop_assert_eq!(usage.inflight, 0);
        }
    }

    #[test]
    fn known_body_position_reuses_page_without_accumulating_message(
        message in any::<u64>(),
        offset in 1u64..100_000_000,
        chunk_number in 1u64..100_000,
        length in 1usize..128,
    ) {
        let mut cache = HistoryPages::new(limits(), 1, view()).unwrap();
        let position = BodyPosition {
            cursor: Some(BodyCursor {
                view: view(), message, field: BodyField::Content,
                next_chunk: chunk_number,
            }),
            offset,
        };
        let request = body(message, position.clone());
        let job = super::tests::pending(&mut cache, request.clone(), true);
        let id = finish(&mut cache, job, Page::Body(BodyChunk {
            message,
            start: position,
            page: BodyPage { bytes: vec![b'x'; length], next: None },
        }));
        prop_assert!(matches!(
            cache.request(request, budget(), true).unwrap(),
            RequestState::Ready(hit) if hit == id,
        ), "已知正文位置应命中原页");
        prop_assert_eq!(cache.body_position(id).unwrap().offset(), offset);
        prop_assert_eq!(cache.usage().body_pages, 1);
        prop_assert_eq!(cache.usage().inflight, 0);
    }
}
