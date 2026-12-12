//! Journal 实体版本的受管只读合同。
use crate::entity_query::*;
use crate::history::{HistoryResult, PageBudget};
use crate::{Application, Error, LocalFuture, Result};
use composition_compat::{Contract, ExportObject, component_interface};
use std::{future::Future, rc::Rc};

/// 可信宿主按固定持久根访问实体的接口身份。
pub const INTERFACE: &str = "agent.entity_storage/v2";

/// 返回实体目录、正文与变更页的唯一合同。
pub fn contract() -> Contract {
    EntityService::contract()
}

/// 由稳定 Journal owner 实现，存储错误保留原始类别。
pub trait EntityServiceBackend {
    /// 取得最新已确认的实体根。
    fn view(
        &self,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<EntityView>>>;

    /// 读取当前根的活动目录；根推进时返回 Conflict。
    fn active(
        &self,
        view: EntityView,
        kind: ActiveKind,
        cursor: Option<ActiveCursor>,
        budget: PageBudget,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<ActivePage>>>;

    /// 在固定根内按类别及所有者读取目录。
    fn directory(
        &self,
        view: EntityView,
        namespace: String,
        owner: String,
        cursor: Option<EntityDirectoryCursor>,
        budget: PageBudget,
    ) -> LocalFuture<
        composition_compat::Result<HistoryResult<EntityDirectoryPage>>,
    >;

    /// 读取固定版本的正文片段。
    fn read(
        &self,
        view: EntityView,
        key: EntityKey,
        cursor: Option<EntityBodyCursor>,
        budget: PageBudget,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<EntityBodyPage>>>;

    /// 按稳定顺序读取两次已确认根之间的变更。
    fn changes(
        &self,
        view: EntityView,
        after_generation: u64,
        cursor: Option<EntityChangeCursor>,
        budget: PageBudget,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<EntityChangePage>>>;
}

/// 导出真实存储 owner 的类型化实体查询对象。
pub struct EntityService {
    backend: Rc<dyn EntityServiceBackend>,
}

impl EntityService {
    /// 绑定同一 Journal 的受管后端。
    pub fn new(backend: Rc<dyn EntityServiceBackend>) -> Self {
        Self { backend }
    }
}

#[component_interface(
    namespace = "agent",
    name = "entity_storage",
    version = 2
)]
impl EntityService {
    /// 读取已持久确认的根身份和序号。
    pub async fn view(
        &self,
    ) -> composition_compat::Result<HistoryResult<EntityView>> {
        self.backend.view().await
    }

    /// 读取当前根活动页；Conflict 后重新取得 view 并从首页读取。
    pub async fn active(
        &self,
        view: EntityView,
        kind: ActiveKind,
        cursor: Option<ActiveCursor>,
        budget: PageBudget,
    ) -> composition_compat::Result<HistoryResult<ActivePage>> {
        self.backend.active(view, kind, cursor, budget).await
    }

    /// 按键集游标读取有界实体目录。
    pub async fn directory(
        &self,
        view: EntityView,
        namespace: String,
        owner: String,
        cursor: Option<EntityDirectoryCursor>,
        budget: PageBudget,
    ) -> composition_compat::Result<HistoryResult<EntityDirectoryPage>> {
        self.backend
            .directory(view, namespace, owner, cursor, budget)
            .await
    }

    /// 读取当前实体版本的有界 JSON 字节片段。
    pub async fn read(
        &self,
        view: EntityView,
        key: EntityKey,
        cursor: Option<EntityBodyCursor>,
        budget: PageBudget,
    ) -> composition_compat::Result<HistoryResult<EntityBodyPage>> {
        self.backend.read(view, key, cursor, budget).await
    }

    /// 读取指定代次之后的持久增删变更。
    pub async fn changes(
        &self,
        view: EntityView,
        after_generation: u64,
        cursor: Option<EntityChangeCursor>,
        budget: PageBudget,
    ) -> composition_compat::Result<HistoryResult<EntityChangePage>> {
        self.backend
            .changes(view, after_generation, cursor, budget)
            .await
    }
}

/// 可信宿主的分页客户端，调用沿原 Application 的 core 作用域执行。
///
/// 领域消费者负责选择可读实体；模型工具继续使用带实时授权的领域门面。
/// TODO：查询门面接入每页的调用身份、可见性与实时授权复核。
#[derive(Clone)]
pub struct Client {
    application: Application,
}

impl Client {
    /// 使用已安装 Journal 的原 Application。
    pub fn new(application: Application) -> Self {
        Self { application }
    }

    /// 固定当前持久根。
    pub async fn view(&self) -> Result<HistoryResult<EntityView>> {
        self.query(|client| async move { client.view().await })
            .await
    }

    /// 读取当前根活动页；Conflict 后重取 view 和首页。
    pub async fn active(
        &self,
        view: EntityView,
        kind: ActiveKind,
        cursor: Option<ActiveCursor>,
        budget: PageBudget,
    ) -> Result<HistoryResult<ActivePage>> {
        self.query(move |client| async move {
            client.active(view, kind, cursor, budget).await
        })
        .await
    }

    /// 在同一持久根下续读实体目录。
    pub async fn directory(
        &self,
        view: EntityView,
        namespace: String,
        owner: String,
        cursor: Option<EntityDirectoryCursor>,
        budget: PageBudget,
    ) -> Result<HistoryResult<EntityDirectoryPage>> {
        self.query(move |client| async move {
            client
                .directory(view, namespace, owner, cursor, budget)
                .await
        })
        .await
    }

    /// 根据实体地址读取固定版本的正文片段。
    pub async fn read(
        &self,
        view: EntityView,
        key: EntityKey,
        cursor: Option<EntityBodyCursor>,
        budget: PageBudget,
    ) -> Result<HistoryResult<EntityBodyPage>> {
        self.query(move |client| async move {
            client.read(view, key, cursor, budget).await
        })
        .await
    }

    /// 在固定上界内补取变更，完成全部页面后再推进消费者水位。
    pub async fn changes(
        &self,
        view: EntityView,
        after_generation: u64,
        cursor: Option<EntityChangeCursor>,
        budget: PageBudget,
    ) -> Result<HistoryResult<EntityChangePage>> {
        self.query(move |client| async move {
            client.changes(view, after_generation, cursor, budget).await
        })
        .await
    }

    async fn query<T, F, Fut>(&self, operation: F) -> Result<HistoryResult<T>>
    where
        F: FnOnce(EntityServiceClient) -> Fut,
        Fut: Future<Output = composition_compat::Result<HistoryResult<T>>>,
    {
        let scope = self
            .application
            .scope("entities.read", vec![INTERFACE.into()])
            .await
            .map_err(bridge)?;
        let result = async {
            let context = scope.context();
            let object = context.require_object(INTERFACE).await?;
            let client = EntityServiceClient::new(object, context)?;
            operation(client).await
        }
        .await
        .map_err(bridge);
        let cleanup = scope.close().await.map_err(bridge);
        let value = result?;
        cleanup?;
        Ok(value)
    }
}

fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("实体查询组件调用失败：{error}"))
}
