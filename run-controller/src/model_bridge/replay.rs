pub use magumu_session_api::ModelReplay;
use sha2::{Digest, Sha256};

pub(crate) fn replay_domain(
    adapter: &str,
    provider: &str,
    endpoint: &str,
    model: &str,
) -> String {
    let mut hash = Sha256::new();
    for part in [adapter, provider, endpoint, model] {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    format!("{:x}", hash.finalize())
}
