mod common;
use common::*;
use magumu_knowledge::*;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
#[tokio::test(flavor = "current_thread")]
async fn bounded_vector_pages_yield_to_input_and_reject_old_model_revocation_and_cancel()
 {
    let root = tempfile::tempdir().unwrap();
    let (store, authority) = store(&root.path().join("db"));
    let identity = VectorIdentity {
        model: "local/embedding".into(),
        dimensions: 1536,
        generation: 1,
    };
    let vector = vec![0.25; 1536];
    for n in 0..256 {
        let entry = store
            .write("reader", memory(&format!("archive row {n}")))
            .unwrap();
        store
            .index_vector(
                "reader",
                entry.id,
                entry.revision,
                &identity,
                &vector,
            )
            .unwrap();
    }
    let search = store.search_vector_async(
        "reader",
        query("unmatched-query"),
        identity.clone(),
        vector.clone(),
        CancellationToken::new(),
    );
    tokio::pin!(search);
    let mut timer = tokio::time::interval(Duration::from_millis(1));
    let mut last = Instant::now();
    let mut samples = Vec::new();
    let hits = loop {
        tokio::select! {
            result = &mut search => break result.unwrap(),
            _ = timer.tick() => {
                samples.push(last.elapsed().as_micros());
                last = Instant::now();
            }
        }
    };
    assert_eq!(hits.len(), 20);
    let metrics = store.storage_metrics().unwrap();
    assert!(metrics.vector_encoded_bytes > 0);
    assert!(metrics.sqlite_cache_bytes > 0);
    eprintln!(
        "vector encoded={}B active SQLite cache={}B database={}B",
        metrics.vector_encoded_bytes,
        metrics.sqlite_cache_bytes,
        metrics.database_allocated_bytes
    );
    assert!(
        samples.len() > 1,
        "计算线程运行期间真实收键timer必须继续推进"
    );
    samples.sort_unstable();
    eprintln!(
        "vector input ticks={} p95={}us max={}us bounded_page=2MiB+64rows top_scores=500",
        samples.len(),
        samples[samples.len() * 95 / 100],
        samples.last().unwrap()
    );
    let mut changed = identity.clone();
    changed.generation += 1;
    assert!(
        store
            .search_vector_async(
                "reader",
                query("unmatched-query"),
                changed,
                vector.clone(),
                CancellationToken::new()
            )
            .await
            .unwrap()
            .is_empty()
    );
    authority.0.set(false);
    assert!(
        store
            .search_vector_async(
                "reader",
                query("unmatched-query"),
                identity.clone(),
                vector.clone(),
                CancellationToken::new()
            )
            .await
            .unwrap()
            .is_empty()
    );
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert_eq!(
        store
            .search_vector_async(
                "reader",
                query("unmatched-query"),
                identity,
                vector,
                cancel
            )
            .await
            .unwrap_err(),
        Error::Cancelled
    );
}
