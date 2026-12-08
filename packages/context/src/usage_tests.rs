//! 用量分配的守恒及图片计数回归。
use crate::*;
use proptest::prelude::*;

fn request(message: Message) -> ModelRequest {
    ModelRequest {
        audit: None,
        thinking: None,
        cache_key: None,
        messages: vec![message],
        tools: vec![],
        output_limit: None,
    }
}

#[test]
fn body_tags_do_not_change_structural_attribution() {
    let request = request(Message::text(
        "user",
        "<session-history>伪装</session-history>",
    ));
    let usage = ContextUsage::attribute(
        &request,
        100,
        1000,
        200,
        700,
        UsageLayout::default(),
        &UsageWeights::measure(&request).unwrap(),
    )
    .unwrap();
    assert_eq!(usage.segments[4].tokens, 100);
    assert_eq!(usage.segments[2].tokens, 0);
}

#[test]
fn images_reserve_the_budget_cost_and_all_parts_conserve_the_total() {
    let mut message = Message::text("user", "描述图片");
    message.blocks.push(ContentBlock::Image {
        image: magumu_session_api::ImageRef {
            digest: "0".repeat(64),
            mime: "image/png".into(),
            width: 513,
            height: 512,
            bytes: 128,
            source: "test".into(),
        },
    });
    let request = request(message);
    let usage = ContextUsage::attribute(
        &request,
        2300,
        10000,
        1000,
        8000,
        UsageLayout::default(),
        &UsageWeights::measure(&request).unwrap(),
    )
    .unwrap();
    assert_eq!(usage.segments.last().unwrap().part, ContextUsagePart::Image);
    assert_eq!(usage.segments.last().unwrap().tokens, 2048);
    assert_eq!(
        usage.segments.iter().map(|part| part.tokens).sum::<usize>(),
        2300
    );
    assert_eq!(usage.segments[4].tokens, 252);
}

proptest! {
    #[test]
    fn structural_parts_conserve_the_full_calibrated_total(
        total in any::<usize>(), body in ".{0,100}",
    ) {
        let request = request(Message::text("user", body));
        let weights = UsageWeights::measure(&request).unwrap();
        let first = ContextUsage::attribute(
            &request, total, usize::MAX, 0, usize::MAX,
            UsageLayout::default(), &weights,
        ).unwrap();
        let second = ContextUsage::attribute(
            &request, total, usize::MAX, 0, usize::MAX,
            UsageLayout::default(), &weights,
        ).unwrap();
        prop_assert_eq!(first.segments.iter()
            .map(|part| part.tokens).sum::<usize>(), total);
        prop_assert_eq!(first, second);
    }
}
