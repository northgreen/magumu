//! 长历史下候选构建与读集核对的真实分配计数。
use crate::candidate_tests::fixture;
use crate::*;
use proptest::prelude::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct CountingAllocator;
thread_local! {
    static TRACK: Cell<bool> = const { Cell::new(false) };
    static BYTES: Cell<usize> = const { Cell::new(0) };
}

fn record(bytes: usize) {
    let _ = TRACK.try_with(|track| {
        if track.get() {
            let _ = BYTES.try_with(|count| count.set(count.get() + bytes));
        }
    });
}

// 测试计数器只记录当前线程，内存操作原样交给系统分配器。
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        // SAFETY: 调用方传入的合法布局原样传递。
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: 指针及布局保持分配器调用合同。
        unsafe { System.dealloc(pointer, layout) }
    }
    unsafe fn realloc(
        &self,
        pointer: *mut u8,
        layout: Layout,
        size: usize,
    ) -> *mut u8 {
        record(size);
        // SAFETY: 指针、布局及新尺寸原样传递。
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn allocated<T>(action: impl FnOnce() -> T) -> (T, usize) {
    struct Stop;
    impl Drop for Stop {
        fn drop(&mut self) {
            TRACK.with(|track| track.set(false));
        }
    }
    BYTES.with(|count| count.set(0));
    TRACK.with(|track| track.set(true));
    let stop = Stop;
    let result = action();
    drop(stop);
    (result, BYTES.with(Cell::get))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]

    #[test]
    fn unrelated_history_does_not_increase_candidate_allocations(
        base in 1u64..1_000_000, text in "[a-z]{1,16}",
        count in 64usize..128, body_size in 4096usize..8192,
    ) {
        let (mut state, owner, message) = fixture(base, text.clone());
        let recipients = [owner];
        let short_message = message.clone();
        let (_, short) = allocated(|| post(&state, short_message,
            &recipients).unwrap());
        state.create(base + 100, text, base + 101, vec![],
            Budget::default(), &Principal::User).unwrap();
        for index in 0..count {
            state.messages.push(GroupMessage {
                id: base + 200 + index as Id, group: base + 100,
                author: Principal::User, text: "x".repeat(body_size),
                blocks: vec![], reply_to: None,
                root: base + 200 + index as Id,
                hops: 0, deliveries: vec![], created_ms: base,
            });
        }
        let old_pointer = state.messages[0].text.as_ptr();
        let (candidate, long) = allocated(|| {
            post(&state, message, &recipients).unwrap()
        });
        prop_assert_eq!(long, short);
        let (current, checking) = allocated(|| candidate.is_current(&state));
        prop_assert!(current);
        prop_assert_eq!(checking, 0);
        candidate.apply_to(&mut state).unwrap();
        prop_assert_eq!(state.messages[0].text.as_ptr(), old_pointer);
        prop_assert_eq!(state.messages.len(), count + 1);
    }

    #[test]
    fn existing_delivery_candidates_keep_constant_allocation_cost(
        base in 1u64..1_000_000, text in "[a-z]{1,16}",
        count in 64usize..128, body_size in 4096usize..8192,
    ) {
        let (mut state, mut owner, message) = fixture(base, text.clone());
        state.insert_post(message.clone()).unwrap();
        owner.input += 10;
        let mut router = owner.clone();
        router.agent = base + 1;
        router.input += 10;
        let decision = RoutingDecision {
            group: base, message: message.id, source: Principal::User,
            revision: 0, routing_revision: 0,
            recipients: vec![router.agent], created_ms: base,
        };
        let build = |state: &State| vec![
            route(state, decision.clone(), std::slice::from_ref(&router))
                .unwrap(),
            retry(state, &Principal::User, base, message.id, &owner, false)
                .unwrap(),
            inserted(state, owner.session, message.deliveries[0].input, 0),
            session_changed(state, owner.agent, owner.session),
            members_changed(state, base),
        ];
        let (_, short) = allocated(|| build(&state));
        state.create(base + 100, text, base + 101, vec![],
            Budget::default(), &Principal::User).unwrap();
        for index in 0..count {
            state.messages.push(GroupMessage {
                id: base + 200 + index as Id, group: base + 100,
                author: Principal::User, text: "x".repeat(body_size),
                blocks: vec![], reply_to: None,
                root: base + 200 + index as Id,
                hops: 0, deliveries: vec![], created_ms: base,
            });
        }
        let (candidates, long) = allocated(|| build(&state));
        prop_assert_eq!(long, short);
        let (current, checking) = allocated(|| candidates.iter()
            .all(|candidate| candidate.is_current(&state)));
        prop_assert!(current);
        prop_assert_eq!(checking, 0);
    }
}
