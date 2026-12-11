//! 输入顺序、取消观察和容量限制的确定性测试。
use super::*;
use proptest::prelude::*;
use std::{cell::RefCell, rc::Rc};

fn completion() -> Completion {
    Completion {
        result: Ok(InputReply {
            command: None,
            auto_assign: None,
            quitting: false,
        }),
        viewport: false,
    }
}

proptest! {
    #[test]
    fn accepted_calls_keep_order_and_both_budgets(
        inputs in prop::collection::vec((0usize..MAX_BYTES * 2, any::<bool>()),
            1..600),
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build().unwrap();
        runtime.block_on(async {
            let mut queue = InputDispatch::default();
            let observed = Rc::new(RefCell::new(Vec::new()));
            let mut accepted = Vec::new();
            for (id, (bytes, drain)) in inputs.into_iter().enumerate() {
                let observed = observed.clone();
                let admitted = queue.push(bytes, async move {
                    observed.borrow_mut().push(id);
                    completion()
                }.boxed_local());
                if admitted.is_ok() {
                    accepted.push(id);
                } else {
                    assert!(matches!(admitted,
                        Err(Error::InvalidTransition(_))));
                }
                assert!(queue.calls.len() <= MAX_EVENTS);
                assert!(queue.bytes <= MAX_BYTES);
                if drain && !queue.is_empty() {
                    queue.next().await.result.unwrap();
                }
            }
            while !queue.is_empty() {
                queue.next().await.result.unwrap();
            }
            assert_eq!(*observed.borrow(), accepted);
            assert_eq!(queue.bytes, 0);
        });
    }
}

#[tokio::test]
async fn select_cancellation_keeps_the_head_and_clear_drops_every_call() {
    struct Dropped(Rc<RefCell<usize>>);
    impl Drop for Dropped {
        fn drop(&mut self) {
            *self.0.borrow_mut() += 1;
        }
    }
    let dropped = Rc::new(RefCell::new(0));
    let mut queue = InputDispatch::default();
    let (release, wait) = tokio::sync::oneshot::channel::<()>();
    let head = Dropped(dropped.clone());
    queue
        .push(
            1,
            async move {
                let _head = head;
                wait.await.unwrap();
                completion()
            }
            .boxed_local(),
        )
        .unwrap();
    let tail = Dropped(dropped.clone());
    queue
        .push(
            1,
            async move {
                let _tail = tail;
                panic!("tail ran before head completed");
            }
            .boxed_local(),
        )
        .unwrap();
    for _ in 0..16 {
        tokio::select! {
            biased;
            _ = queue.next() => panic!("blocked input completed"),
            _ = std::future::ready(()) => {},
        }
        assert_eq!(queue.calls.len(), 2);
    }
    assert_eq!(*dropped.borrow(), 0);
    queue.clear();
    assert_eq!(*dropped.borrow(), 2);
    assert!(release.send(()).is_err());
    assert!(queue.is_empty());
    assert_eq!(queue.bytes, 0);
}

#[test]
fn event_capacity_rejects_explicitly_and_recovers_after_clear() {
    let mut queue = InputDispatch::default();
    for _ in 0..MAX_EVENTS {
        queue.push(0, async { completion() }.boxed_local()).unwrap();
    }
    assert!(matches!(
        queue.push(0, async { completion() }.boxed_local()),
        Err(Error::InvalidTransition(_)),
    ));
    queue.clear();
    queue
        .push(MAX_BYTES, async { completion() }.boxed_local())
        .unwrap();
    assert!(queue.push(1, async { completion() }.boxed_local()).is_err());
}

#[tokio::test]
async fn stalled_head_257th_rejection_and_progress_keep_fifo() {
    let mut queue = InputDispatch::default();
    let observed = Rc::new(RefCell::new(Vec::new()));
    let (release, wait) = tokio::sync::oneshot::channel::<()>();
    let first = observed.clone();
    queue
        .push(
            1,
            async move {
                wait.await.unwrap();
                first.borrow_mut().push(0);
                completion()
            }
            .boxed_local(),
        )
        .unwrap();
    for id in 1..MAX_EVENTS {
        let observed = observed.clone();
        queue
            .push(
                1,
                async move {
                    observed.borrow_mut().push(id);
                    completion()
                }
                .boxed_local(),
            )
            .unwrap();
    }
    assert!(queue.next().now_or_never().is_none());
    let start = queue.waiting_since.unwrap();
    assert!(
        queue
            .waiting_notice_at(start + std::time::Duration::from_millis(249))
            .is_none()
    );
    assert!(
        queue
            .waiting_notice_at(start + std::time::Duration::from_millis(250))
            .is_some()
    );
    assert!(
        queue
            .waiting_notice_at(start + std::time::Duration::from_secs(10))
            .is_none()
    );
    assert!(matches!(
        queue.push(1, async { completion() }.boxed_local()),
        Err(Error::InvalidTransition(_))
    ));
    assert!(observed.borrow().is_empty());
    release.send(()).unwrap();
    queue.next().await.result.unwrap();
    let last = observed.clone();
    queue
        .push(
            1,
            async move {
                last.borrow_mut().push(MAX_EVENTS);
                completion()
            }
            .boxed_local(),
        )
        .unwrap();
    while !queue.is_empty() {
        queue.next().await.result.unwrap();
    }
    assert_eq!(*observed.borrow(), (0..=MAX_EVENTS).collect::<Vec<_>>());
    assert_eq!(queue.bytes, 0);
    assert!(queue.kinds.is_empty());
    assert!(queue.last_progress.is_some());
}
