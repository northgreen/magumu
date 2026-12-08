//! Unicode 原文范围分页的生成不变量；每次续页按稳定身份推进。
use magumu_context::RecoveryStateExt;
use magumu_run_controller::{
    Message, RecoveryState, Session, SourcePart, synchronize,
};
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn content_ranges_reconstruct_every_character_once(
        texts in proptest::collection::vec(
            proptest::collection::vec(any::<char>(), 0..40)
                .prop_map(|chars| chars.into_iter().collect::<String>()),
            1..9,
        ),
        limit in 1usize..18,
        stable_base in 1000u64..1_000_000,
    ) {
        let mut session = Session {
            id: 7,
            messages: texts.iter().map(|text| Message::text("user", text)).collect(),
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
            recovery: RecoveryState {
                next_message: stable_base,
                ..Default::default()
            },
        };
        synchronize(&mut session).unwrap();
        let original = session.messages.clone();
        let mut source = session.recovery.sources[0].reference.clone();
        source.part = SourcePart::Content;
        let expected = texts.concat();
        let mut output = String::new();
        let mut index = 0;
        let mut offset = 0;
        let max_pages = expected.chars().count() + texts.len() + 1;
        let mut finished = false;

        for _ in 0..max_pages {
            let page = session.recovery.expand_range(
                &session.messages, &source, texts.len() - index, offset, limit,
            ).unwrap();
            let page_chars: usize = page.pages.iter().map(|part| part.text.chars().count()).sum();
            prop_assert!(page_chars <= limit);
            for part in page.pages {
                output.push_str(&part.text);
            }
            let Some(next) = page.next_source else {
                finished = true;
                break;
            };
            let next_index = session.recovery.sources.iter()
                .position(|entry| entry.reference.message == next.message).unwrap();
            prop_assert!((next_index, page.next_offset) > (index, offset));
            index = next_index;
            offset = page.next_offset;
            source = next;
        }

        prop_assert!(finished, "continuation must terminate within the character bound");
        prop_assert_eq!(output, expected);
        prop_assert_eq!(serde_json::to_value(&session.messages).unwrap(),
            serde_json::to_value(&original).unwrap());
    }
}
