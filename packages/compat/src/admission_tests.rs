//! 入口预算在等待、取消和关闭交错下保持守恒。
use super::Admission;
use crate::Error;
use proptest::prelude::*;
use std::{
    future::{Future, poll_fn},
    task::Poll,
};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn cancellation_returns_every_budget(
        capacity in 1usize..8, cost in 1usize..128, cancel in 0usize..16,
    ) {
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
            let admission = Admission::new(capacity, 1, capacity * cost);
            let mut held = Vec::new();
            for _ in 0..capacity { held.push(admission.enter(cost).await.unwrap()); }
            for _ in 0..cancel {
                let mut waiting = Box::pin(admission.enter(cost));
                assert!(poll_fn(|cx| Poll::Ready(waiting.as_mut().poll(cx))).await.is_pending());
                assert!(matches!(admission.enter(cost).await, Err(Error::Busy)));
                drop(waiting);
            }
            assert!(matches!(admission.enter(capacity * cost + 1).await,
                Err(Error::PayloadTooLarge)));
            drop(held);
            let all_bytes = admission.enter(capacity * cost).await.unwrap();
            drop(all_bytes);
            let mut held = Vec::new();
            for _ in 0..capacity { held.push(admission.enter(cost).await.unwrap()); }
            drop(held);
            admission.close();
            assert!(matches!(admission.enter(cost).await, Err(Error::Closed)));
        });
    }
}
