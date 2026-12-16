//! 有界读取与写入共用稳定 Journal owner 的后台连接。
use super::Storage;
use crate::Journal;
use magumu_session_api::history::{HistoryError, HistoryResult};
use std::sync::{Arc, Mutex};

/// 排队、读取和结果交付都留在原组件的受管调用中。
pub(in crate::components) async fn execute<T, F>(
    owner: Arc<Mutex<Storage>>,
    operation: F,
) -> HistoryResult<T>
where
    T: Send + 'static,
    F: FnOnce(&Journal) -> HistoryResult<T> + Send + 'static,
{
    execute_with_error(owner, || HistoryError::WorkerFailed, operation).await
}

pub(super) async fn execute_with_error<T, E, F>(
    owner: Arc<Mutex<Storage>>,
    worker_failed: fn() -> E,
    operation: F,
) -> Result<T, E>
where
    T: Send + 'static,
    E: Send + 'static,
    F: FnOnce(&Journal) -> Result<T, E> + Send + 'static,
{
    tokio::task::spawn_blocking(move || {
        let storage = owner.lock().map_err(|_| worker_failed())?;
        operation(&storage.journal)
    })
    .await
    .map_err(|_| worker_failed())?
}
