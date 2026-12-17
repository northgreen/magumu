//! 可信宿主的只读历史合同；页面沿原应用的受管作用域读取。
use crate::history::*;
use crate::source_work::OwnedSourceSegment;
use crate::{Application, Error, LocalFuture, Result, SourceEntry};
use composition_compat::{Contract, ExportObject, component_interface};
use std::{future::Future, rc::Rc};

/// 由宿主显式授予的只读历史接口。
pub const INTERFACE: &str = "agent.history_storage/v5";

/// 返回只读历史的唯一公共合同。
pub fn contract() -> Contract {
    HistoryService::contract()
}

/// Journal owner 提供的只读操作；存储失败保留明确错误类型。
pub trait HistoryServiceBackend {
    /// Read the bounded prefix of exact, contiguous message sources.
    fn read_messages(
        &self,
        view: FrozenView,
        sources: Vec<SourceEntry>,
        max_bytes: usize,
    ) -> LocalFuture<
        composition_compat::Result<HistoryResult<OwnedSourceSegment>>,
    >;
    /// 直接定位首尾或指定顺序位置附近的来源页。
    fn window(
        &self,
        view: FrozenView,
        anchor: Option<u64>,
        backwards: bool,
        budget: PageBudget,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<MetadataWindow>>>;
    /// 冻结指定来源会话最后确认的原文水位。
    fn latest(
        &self,
        scope: HistoryScope,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<FrozenView>>>;

    /// 按冻结视图读取来源目录。
    fn directory(
        &self,
        view: FrozenView,
        cursor: Option<MetadataCursor>,
        budget: PageBudget,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<MetadataPage>>>;

    /// 按冻结视图读取指定正文页。
    fn read(
        &self,
        view: FrozenView,
        message: u64,
        field: BodyField,
        cursor: Option<BodyCursor>,
        budget: PageBudget,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<BodyPage>>>;

    /// Read the Content tail or the page ending before a chunk boundary.
    fn read_content_before(
        &self,
        view: FrozenView,
        message: u64,
        before_chunk: Option<u64>,
        budget: PageBudget,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<ContentPage>>>;

    /// 读取冻结视图内序列化 Message 的字节数。
    fn message_size(
        &self,
        view: FrozenView,
        message: u64,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<u64>>>;

    /// 读取冻结水位下的来源版本。
    fn version(
        &self,
        view: FrozenView,
        message: u64,
    ) -> LocalFuture<composition_compat::Result<HistoryResult<u64>>>;
}

/// 只委托真实 Journal owner 的公共合同对象。
pub struct HistoryService {
    backend: Rc<dyn HistoryServiceBackend>,
}

impl HistoryService {
    /// 绑定宿主后端，共用其受管生命周期。
    pub fn new(backend: Rc<dyn HistoryServiceBackend>) -> Self {
        Self { backend }
    }
}

#[component_interface(
    namespace = "agent",
    name = "history_storage",
    version = 5
)]
impl HistoryService {
    /// Read the bounded prefix of exact messages at the frozen waterline.
    pub async fn read_messages(
        &self,
        view: FrozenView,
        sources: Vec<SourceEntry>,
        max_bytes: usize,
    ) -> composition_compat::Result<HistoryResult<OwnedSourceSegment>> {
        self.backend.read_messages(view, sources, max_bytes).await
    }
    /// anchor排他；None定位首部或尾部，返回条目保持原文顺序。
    pub async fn window(
        &self,
        view: FrozenView,
        anchor: Option<u64>,
        backwards: bool,
        budget: PageBudget,
    ) -> composition_compat::Result<HistoryResult<MetadataWindow>> {
        self.backend.window(view, anchor, backwards, budget).await
    }
    /// 冻结宿主选定来源会话的最新持久水位。
    pub async fn latest(
        &self,
        scope: HistoryScope,
    ) -> composition_compat::Result<HistoryResult<FrozenView>> {
        self.backend.latest(scope).await
    }

    /// 通过键集游标获取有界来源目录。
    pub async fn directory(
        &self,
        view: FrozenView,
        cursor: Option<MetadataCursor>,
        budget: PageBudget,
    ) -> composition_compat::Result<HistoryResult<MetadataPage>> {
        self.backend.directory(view, cursor, budget).await
    }

    /// 读取冻结视图内指定消息的正文页。
    pub async fn read(
        &self,
        view: FrozenView,
        message: u64,
        field: BodyField,
        cursor: Option<BodyCursor>,
        budget: PageBudget,
    ) -> composition_compat::Result<HistoryResult<BodyPage>> {
        self.backend
            .read(view, message, field, cursor, budget)
            .await
    }

    /// Read the Content tail (`None`) or end strictly before `before_chunk`.
    pub async fn read_content_before(
        &self,
        view: FrozenView,
        message: u64,
        before_chunk: Option<u64>,
        budget: PageBudget,
    ) -> composition_compat::Result<HistoryResult<ContentPage>> {
        self.backend
            .read_content_before(view, message, before_chunk, budget)
            .await
    }

    /// 读取冻结视图内序列化 Message 的字节数。
    pub async fn message_size(
        &self,
        view: FrozenView,
        message: u64,
    ) -> composition_compat::Result<HistoryResult<u64>> {
        self.backend.message_size(view, message).await
    }

    /// 取得冻结水位下的来源版本或删除状态。
    pub async fn version(
        &self,
        view: FrozenView,
        message: u64,
    ) -> composition_compat::Result<HistoryResult<u64>> {
        self.backend.version(view, message).await
    }
}

/// 复用宿主 Application，每次查询均经 core 的受控作用域。
///
/// 当前仅供可信 host 使用；外围 Coordinator 选定 source 后授予读取能力。
/// TODO(queryfacade liveauth)：查询门面接入逐页实时授权。
#[derive(Clone)]
pub struct Client {
    application: Application,
}

impl Client {
    /// Read exact, contiguous frozen messages via the Journal owner.
    pub(crate) async fn read_messages(
        &self,
        view: FrozenView,
        sources: Vec<SourceEntry>,
        max_bytes: usize,
    ) -> Result<HistoryResult<OwnedSourceSegment>> {
        self.query(move |client| async move {
            client.read_messages(view, sources, max_bytes).await
        })
        .await
    }

    /// 按可视区域需要从前后续读，避免为了定位尾部遍历全部目录。
    pub async fn window(
        &self,
        view: FrozenView,
        anchor: Option<u64>,
        backwards: bool,
        budget: PageBudget,
    ) -> Result<HistoryResult<MetadataWindow>> {
        self.query(move |client| async move {
            client.window(view, anchor, backwards, budget).await
        })
        .await
    }
    /// 绑定已安装 Journal 的原应用。
    pub fn new(application: Application) -> Self {
        Self { application }
    }

    /// 获取指定会话最后确认的冻结读取视图。
    pub async fn latest(
        &self,
        scope: HistoryScope,
    ) -> Result<HistoryResult<FrozenView>> {
        self.query(move |client| async move { client.latest(scope).await })
            .await
    }

    /// 读取有界来源目录，游标绑定传入视图。
    pub async fn directory(
        &self,
        view: FrozenView,
        cursor: Option<MetadataCursor>,
        budget: PageBudget,
    ) -> Result<HistoryResult<MetadataPage>> {
        self.query(move |client| async move {
            client.directory(view, cursor, budget).await
        })
        .await
    }

    /// 按消息及正文表示续读有界页面。
    pub async fn read(
        &self,
        view: FrozenView,
        message: u64,
        field: BodyField,
        cursor: Option<BodyCursor>,
        budget: PageBudget,
    ) -> Result<HistoryResult<BodyPage>> {
        self.query(move |client| async move {
            client.read(view, message, field, cursor, budget).await
        })
        .await
    }

    /// Read a bounded Content page from the tail or an exclusive chunk bound.
    pub async fn read_content_before(
        &self,
        view: FrozenView,
        message: u64,
        before_chunk: Option<u64>,
        budget: PageBudget,
    ) -> Result<HistoryResult<ContentPage>> {
        self.query(move |client| async move {
            client
                .read_content_before(view, message, before_chunk, budget)
                .await
        })
        .await
    }

    /// 通过受管存储查询序列化 Message 的字节数。
    pub async fn message_size(
        &self,
        view: FrozenView,
        message: u64,
    ) -> Result<HistoryResult<u64>> {
        self.query(move |client| async move {
            client.message_size(view, message).await
        })
        .await
    }

    /// 查询冻结视图中的原文版本。
    pub async fn version(
        &self,
        view: FrozenView,
        message: u64,
    ) -> Result<HistoryResult<u64>> {
        self.query(
            move |client| async move { client.version(view, message).await },
        )
        .await
    }

    async fn query<T, F, Fut>(&self, operation: F) -> Result<HistoryResult<T>>
    where
        F: FnOnce(HistoryServiceClient) -> Fut,
        Fut: Future<Output = composition_compat::Result<HistoryResult<T>>>,
    {
        let scope = self
            .application
            .scope("history.read", vec![INTERFACE.into()])
            .await
            .map_err(bridge)?;
        let result = async {
            let context = scope.context();
            let object = context.require_object(INTERFACE).await?;
            let client = HistoryServiceClient::new(object, context)?;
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
    Error::Protocol(format!("历史组件调用失败：{error}"))
}
