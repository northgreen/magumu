use super::*;
use proptest::prelude::*;

proptest! {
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
