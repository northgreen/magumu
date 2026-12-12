//! 历史库的受管 owner；SQLite 操作及最终释放均在后台执行。
use crate::journal::history::HistoryStore;
use crate::{Message, SourceRef};
use composition_compat::{
    Effect, ExportObject, GuestContext, LocalExecutor, Value,
    component_interface,
};
use magumu_session_api::history::*;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// 独立历史存储合同，读取授权由签发调用作用域的宿主检查。
pub const INTERFACE: &str = "agent.history_storage/v1";

#[derive(Default)]
pub(crate) struct State {
    connection: Option<HistoryStore>,
    closed: bool,
}
type Store = Arc<Mutex<State>>;

/// 文件与连接由此组件持有，客户端通过 core 访问有界页面。
#[derive(composition_host::Component)]
#[component(initialize = initialize)]
pub(crate) struct HistoryService {
    /// 宿主选定的历史数据库路径。
    #[input]
    path: PathBuf,
    /// 单块正文上限。
    #[input]
    chunk_bytes: usize,
    /// 单条目录元数据上限。
    #[input]
    metadata_bytes: usize,
    /// SQLite 页面缓存 KiB。
    #[input]
    cache_kib: usize,
    /// 由装配方建立的稳定连接槽。
    #[input]
    store: Store,
}

/// 返回历史存储的唯一接口声明。
pub fn contract() -> composition_compat::Contract {
    HistoryService::contract()
}

#[component_interface(
    namespace = "agent",
    name = "history_storage",
    version = 1
)]
impl HistoryService {
    /// 保存一条来源；调用者只在返回持久回执后确认该事实。
    pub async fn append(
        &self,
        txid: String,
        source: SourceRef,
        ordinal: u64,
        entity_version: u64,
        message: Message,
    ) -> composition_compat::Result<HistoryResult<CommitReceipt>> {
        Ok(run(self.store.clone(), move |store| {
            store.append(&txid, &source, ordinal, entity_version, &message)
        })
        .await)
    }

    /// 查询结果未知的事务，避免重复产生持久效果。
    pub async fn receipt(
        &self,
        txid: String,
    ) -> composition_compat::Result<HistoryResult<Option<CommitReceipt>>> {
        Ok(run(self.store.clone(), move |store| store.receipt(&txid)).await)
    }

    /// 从真实持久回执取得固定版本视图。
    pub async fn freeze(
        &self,
        receipt: CommitReceipt,
    ) -> composition_compat::Result<HistoryResult<FrozenView>> {
        Ok(run(self.store.clone(), move |store| store.freeze(&receipt)).await)
    }

    /// 通过键集游标获取有限来源目录。
    pub async fn directory(
        &self,
        view: FrozenView,
        cursor: Option<MetadataCursor>,
        budget: PageBudget,
    ) -> composition_compat::Result<HistoryResult<MetadataPage>> {
        Ok(run(self.store.clone(), move |store| {
            store.directory(&view, cursor.as_ref(), budget)
        })
        .await)
    }

    /// 只读取指定消息的当前正文页。
    pub async fn read(
        &self,
        view: FrozenView,
        message: u64,
        field: BodyField,
        cursor: Option<BodyCursor>,
        budget: PageBudget,
    ) -> composition_compat::Result<HistoryResult<BodyPage>> {
        Ok(run(self.store.clone(), move |store| {
            store.read(&view, message, field, cursor.as_ref(), budget)
        })
        .await)
    }

    /// 取得当前冻结水位下的来源版本或删除状态。
    pub async fn version(
        &self,
        view: FrozenView,
        message: u64,
    ) -> composition_compat::Result<HistoryResult<u64>> {
        Ok(run(self.store.clone(), move |store| {
            store.version(&view, message)
        })
        .await)
    }

    /// 记录保留历史版本的删除；宿主负责实时授权检查。
    pub async fn tombstone(
        &self,
        txid: String,
        source: SourceRef,
        expected_version: u64,
    ) -> composition_compat::Result<HistoryResult<CommitReceipt>> {
        Ok(run(self.store.clone(), move |store| {
            store.tombstone(&txid, &source, expected_version)
        })
        .await)
    }
}

async fn run<T, F>(store: Store, operation: F) -> HistoryResult<T>
where
    T: Send + 'static,
    F: FnOnce(&mut HistoryStore) -> HistoryResult<T> + Send + 'static,
{
    tokio::task::spawn_blocking(move || {
        let mut guard = store.lock().map_err(|_| HistoryError::WorkerFailed)?;
        operation(guard.connection.as_mut().ok_or(HistoryError::Closed)?)
    })
    .await
    .map_err(|_| HistoryError::WorkerFailed)?
}

async fn initialize(
    instance: HistoryService,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<HistoryService> {
    // 先登记释放责任，再打开文件；退役标记防止迟到的连接重新发布。
    let store = instance.store.clone();
    let cleanup = executor.endpoint(move |_, _| {
        let store = store.clone();
        Box::pin(async move {
            Ok(Effect::new(
                Value::Null,
                Box::new(move |_| Box::pin(close(store))),
            ))
        })
    })?;
    owner.invoke(cleanup, Value::Null).await?;
    let store = instance.store.clone();
    let path = instance.path.clone();
    let chunk = instance.chunk_bytes;
    let metadata = instance.metadata_bytes;
    let cache = instance.cache_kib;
    tokio::task::spawn_blocking(move || {
        let mut state = store.lock().map_err(|_| HistoryError::WorkerFailed)?;
        if state.closed {
            return Err(HistoryError::Closed);
        }
        if state.connection.is_some() {
            return Err(HistoryError::Conflict);
        }
        state.connection =
            Some(HistoryStore::open(&path, chunk, metadata, cache)?);
        Ok(())
    })
    .await
    .map_err(|error| {
        composition_compat::Error::InvalidOperation(error.to_string())
    })?
    .map_err(|error| {
        composition_compat::Error::InvalidOperation(error.to_string())
    })?;
    Ok(instance)
}

async fn close(store: Store) -> composition_compat::Result<()> {
    tokio::task::spawn_blocking(move || {
        let mut state = store.lock().map_err(|_| {
            composition_compat::Error::InvalidOperation("历史连接锁损坏".into())
        })?;
        state.closed = true;
        let connection = state.connection.take();
        drop(state);
        drop(connection);
        Ok(())
    })
    .await
    .map_err(|error| {
        composition_compat::Error::InvalidOperation(error.to_string())
    })?
}

#[cfg(test)]
mod tests;
