use super::*;
use composition_host::compute::ComputePool;
use proptest::prelude::*;
use std::{cell::Cell, rc::Rc, time::Duration};

fn request(text: String, rounds: usize) -> crate::ModelRequest {
    crate::ModelRequest {
        audit: None,
        thinking: None,
        cache_key: Some("compute-regression".into()),
        messages: (0..rounds)
            .map(|_| Message::text("tool", text.clone()))
            .collect(),
        tools: Vec::new(),
        output_limit: Some(1024),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]
    #[test]
    fn owned_request_conversion_preserves_original_and_neutral_dto(
        text in ".{1,128}", rounds in 1usize..16,
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(async {
            let compute = ComputePool::new(1, 2, 2, 2 * 1024 * 1024).unwrap();
            let original = request(text, rounds);
            let original_json = serde_json::to_value(&original).unwrap();
            let expected = convert::request("roundtrip".into(), &original)
                .unwrap();
            let (returned, converted) = execute(
                compute.clone(), original,
                |input| convert::request("roundtrip".into(), input),
            ).await.unwrap();
            assert_eq!(serde_json::to_value(returned).unwrap(), original_json);
            assert_eq!(converted, expected);
            compute.close().await.unwrap();
        });
    }
}

#[tokio::test(flavor = "current_thread")]
async fn conversion_keeps_ui_live_and_drains_cancelled_work() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let ui_thread = std::thread::current().id();
            let compute = ComputePool::new(1, 2, 2, 2 * 1024 * 1024).unwrap();
            let (entered, running) = tokio::sync::oneshot::channel();
            let (release, blocked) = std::sync::mpsc::channel();
            let pool = compute.clone();
            // 复现已测的12轮长工具输出；门闩让慢计算时段由测试控制。
            let task = tokio::task::spawn_local(execute(
                pool,
                request("long tool output".repeat(4096), 12),
                move |input| {
                    entered.send(std::thread::current().id()).unwrap();
                    blocked.recv_timeout(Duration::from_secs(3)).unwrap();
                    convert::request("blocked".into(), input)
                },
            ));
            let worker_thread =
                tokio::time::timeout(Duration::from_secs(2), running)
                    .await
                    .unwrap()
                    .unwrap();
            assert_ne!(worker_thread, ui_thread);
            let inputs = Rc::new(Cell::new(0));
            let draws = Rc::new(Cell::new(0));
            let mut timer = tokio::time::interval(Duration::from_millis(2));
            for _ in 0..6 {
                tokio::time::timeout(Duration::from_millis(100), timer.tick())
                    .await
                    .unwrap();
                inputs.set(inputs.get() + 1);
                draws.set(inputs.get());
            }
            assert_eq!(inputs.get(), 6);
            assert_eq!(draws.get(), 6);
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
            assert_eq!(compute.status().active, 1);
            let pool = compute.clone();
            let queued = tokio::task::spawn_local(execute(
                pool,
                request("queued".into(), 1),
                |input| convert::request("queued".into(), input),
            ));
            tokio::task::yield_now().await;
            assert_eq!(compute.status().active, 1);
            assert_eq!(compute.status().waiting, 1);
            release.send(()).unwrap();
            queued.await.unwrap().unwrap();
            compute.close().await.unwrap();
            assert_eq!(compute.status().active, 0);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn conversion_rejects_one_byte_budget_and_reserved_capacity() {
    for case in 0..3 {
        let mut input = request("x".into(), 1);
        let limit = if case == 0 { 1 } else { 1024 * 1024 };
        if case == 1 {
            let mut text = String::with_capacity(2 * 1024 * 1024);
            text.push('x');
            input.messages[0].content = text;
        }
        if case == 2 {
            input.messages = Vec::with_capacity(65536);
        }
        let compute = ComputePool::new(1, 1, 1, limit).unwrap();
        let error = execute(compute.clone(), input, |_| -> Result<()> {
            panic!("rejected input reached conversion")
        })
        .await
        .unwrap_err();
        assert_eq!(error, Error::Compute(crate::ComputeError::PayloadTooLarge));
        assert_eq!(compute.status().active, 0);
        compute.close().await.unwrap();
    }
}

#[tokio::test(flavor = "current_thread")]
async fn owned_request_conversion_preserves_business_errors() {
    let compute = ComputePool::new(1, 1, 1, 1024 * 1024).unwrap();
    let error = execute(compute.clone(), request("error".into(), 1), |_| {
        Err::<(), _>(Error::Cancelled)
    })
    .await
    .unwrap_err();
    assert_eq!(error, Error::Cancelled);
    compute.close().await.unwrap();
}
