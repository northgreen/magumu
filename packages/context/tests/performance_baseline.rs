//! Offline context algorithms with scale-sensitive raw observations.
#[path = "performance_baseline/context.rs"]
mod context;
#[path = "../../test-support/performance.rs"]
mod performance;

#[test]
#[ignore = "business-samples-v2 producer; run alone with --test-threads=1"]
fn performance_algorithms() {
    let mut report = performance::Report::new("context-algorithms-20261212-v1");
    for size in [100, 1000] {
        context::collect(&mut report, size);
    }
    report.finish(serde_json::json!({
        "message_counts": [100, 1000], "seed_schedule": "round modulo 1000",
        "model": "offline neutral counting; no transport",
        "cache_states": ["no materialization", "committed prefix replay"],
        "compression": "eligibility and reclaim preparation only",
        "resource": "returned UTF-8 bytes or token/decision count",
    }));
}
