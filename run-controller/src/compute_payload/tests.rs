use super::*;
use proptest::prelude::*;

proptest! {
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
