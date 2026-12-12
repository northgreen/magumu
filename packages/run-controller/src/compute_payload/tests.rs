use super::*;
use proptest::prelude::*;

proptest! {
    #[test]
    fn json_nodes_are_monotonic_and_keep_nested_capacity_separate(
        count in 0usize..4096,
        reserve in 0usize..4096,
    ) {
        prop_assert!(json_object_nodes(count + 1) >= json_object_nodes(count));
        let mut object = serde_json::Map::new();
        let mut content = 0usize;
        for index in 0..count.min(32) {
            let key = format!("key-{index}");
            let value = String::with_capacity(reserve);
            content += key.capacity() + value.capacity();
            object.insert(key, serde_json::Value::String(value));
        }
        let length = object.len();
        let value = serde_json::Value::Object(object);
        prop_assert_eq!(value.heap(), json_object_nodes(length) + content);
    }

    #[test]
    fn runtime_records_charge_vector_and_content_capacity(
        records in 1usize..64,
        reserve in 1usize..4096,
    ) {
        use crate::context::RuntimeContextBuilderExt;
        let session = Session {
            id: 1,
            messages: vec![],
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
            recovery: RecoveryState::default(),
        };
        let mut view = ContextBuilder {
            limit: 32_768, output_reserve: 4096, margin: 1024,
        }.materialize_frozen(
            &session, "", "", &[], &DemoModel, "test",
        ).unwrap().materialization;
        let base = capacity(&view) - view.runtime.heap();
        view.runtime = Vec::with_capacity(records);
        view.runtime.push(magumu_session_api::RuntimeProjectionEntry {
            position: 3,
            content: String::with_capacity(reserve),
        });
        let expected = base
            + view.runtime.capacity()
                * size_of::<magumu_session_api::RuntimeProjectionEntry>()
            + view.runtime[0].content.capacity();
        prop_assert_eq!(capacity(&view), expected);
    }

    #[test]
    fn owned_capacity_counts_unused_string_and_vector_storage(
        reserve in 1usize..8192,
    ) {
        let text = String::with_capacity(reserve);
        prop_assert_eq!(capacity(&text), size_of::<String>() + text.capacity());
        let values = Vec::<String>::with_capacity(reserve);
        let expected = size_of::<Vec<String>>()
            + values.capacity() * size_of::<String>();
        prop_assert_eq!(capacity(&values), expected);
        let json = serde_json::Value::Array(values.into_iter()
            .map(serde_json::Value::String).collect());
        prop_assert!(capacity(&json) >= size_of::<serde_json::Value>());
    }
}

#[test]
fn json_node_estimate_covers_measured_sparse_and_dense_nodes() {
    // Rust 1.90同尺寸键值的独立分配器测量，正文堆分配另算。
    for (entries, measured) in [
        (0, 0),
        (1, 632),
        (6, 632),
        (10, 632),
        (11, 632),
        (12, 1992),
        (23, 2624),
        (100, 11032),
        (1000, 107848),
    ] {
        if size_of::<usize>() == 8 && size_of::<serde_json::Value>() == 32 {
            assert!(json_object_nodes(entries) >= measured);
        }
    }
    assert_eq!(json_object_nodes(0), json_object_nodes(1));
    assert_eq!(json_object_nodes(usize::MAX), usize::MAX);
}

#[tokio::test(flavor = "current_thread")]
async fn saturated_payload_is_rejected_before_compute_admission() {
    let saturated = sum(&[usize::MAX, 1]);
    assert_eq!(saturated, usize::MAX);
    let compute =
        composition_host::compute::ComputePool::new(1, 1, 1, 1024).unwrap();
    let admitted =
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = admitted.clone();
    let result = compute
        .run(saturated, move || {
            observed.store(true, std::sync::atomic::Ordering::SeqCst);
        })
        .await;
    assert!(matches!(
        result,
        Err(composition_compat::Error::PayloadTooLarge)
    ));
    assert!(!admitted.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(compute.status().active, 0);
    compute.close().await.unwrap();
}

#[test]
fn compute_errors_preserve_typed_reason_and_wire_contract() {
    use composition_compat::{ComponentValue, Error as Wire};
    for (wire, expected) in [
        (Wire::Busy, ComputeError::Busy),
        (Wire::Closed, ComputeError::Closed),
        (Wire::PayloadTooLarge, ComputeError::PayloadTooLarge),
        (
            Wire::Panicked("private detail".into()),
            ComputeError::Failed,
        ),
    ] {
        let error = crate::compute_error::map(wire);
        assert_eq!(error, Error::Compute(expected));
        assert_eq!(
            Error::from_value(error.clone().into_value().unwrap()).unwrap(),
            error
        );
    }
}
