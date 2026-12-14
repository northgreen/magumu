use super::Error;
use magumu_session_api::history::{
    BodyCursor, BodyField, BodyPage, ContentPage, FrozenView, HistoryScope,
    MetadataCursor, MetadataPage, MetadataWindow, PageBudget,
};
use magumu_session_api::{LocalFuture, components::history::Client};

/// 可注入的来源读取能力；生产实现由受管 history Client 提供。
///
/// 测试可返回有限页面和明确错误，所有者沿原应用作用域调度 Job。
/// Content 是本接口固定的正文表示。
pub trait Provider {
    /// 冻结指定来源的最新持久水位。
    fn latest(
        &self,
        scope: HistoryScope,
    ) -> LocalFuture<Result<FrozenView, Error>>;

    /// 读取来源目录页。
    fn directory(
        &self,
        view: FrozenView,
        cursor: Option<MetadataCursor>,
        budget: PageBudget,
    ) -> LocalFuture<Result<MetadataPage, Error>>;

    /// 从首尾或排他 ordinal 直接读取有限窗口。
    fn window(
        &self,
        view: FrozenView,
        anchor: Option<u64>,
        backwards: bool,
        budget: PageBudget,
    ) -> LocalFuture<Result<MetadataWindow, Error>>;

    /// 读取单条消息的当前 Content 页。
    fn read(
        &self,
        view: FrozenView,
        message: u64,
        cursor: Option<BodyCursor>,
        budget: PageBudget,
    ) -> LocalFuture<Result<BodyPage, Error>>;
    /// Read Content ending before a chunk, or at the end of the message.
    fn read_before(
        &self,
        _view: FrozenView,
        _message: u64,
        _before_chunk: Option<u64>,
        _budget: PageBudget,
    ) -> LocalFuture<Result<ContentPage, Error>> {
        Box::pin(async { Err(Error::InvalidPosition) })
    }
}

impl Provider for Client {
    fn latest(
        &self,
        scope: HistoryScope,
    ) -> LocalFuture<Result<FrozenView, Error>> {
        let client = self.clone();
        Box::pin(async move {
            client
                .latest(scope)
                .await
                .map_err(Error::Transport)?
                .map_err(Error::History)
        })
    }

    fn directory(
        &self,
        view: FrozenView,
        cursor: Option<MetadataCursor>,
        budget: PageBudget,
    ) -> LocalFuture<Result<MetadataPage, Error>> {
        let client = self.clone();
        Box::pin(async move {
            client
                .directory(view, cursor, budget)
                .await
                .map_err(Error::Transport)?
                .map_err(Error::History)
        })
    }

    fn window(
        &self,
        view: FrozenView,
        anchor: Option<u64>,
        backwards: bool,
        budget: PageBudget,
    ) -> LocalFuture<Result<MetadataWindow, Error>> {
        let client = self.clone();
        Box::pin(async move {
            client
                .window(view, anchor, backwards, budget)
                .await
                .map_err(Error::Transport)?
                .map_err(Error::History)
        })
    }

    fn read(
        &self,
        view: FrozenView,
        message: u64,
        cursor: Option<BodyCursor>,
        budget: PageBudget,
    ) -> LocalFuture<Result<BodyPage, Error>> {
        let client = self.clone();
        Box::pin(async move {
            client
                .read(view, message, BodyField::Content, cursor, budget)
                .await
                .map_err(Error::Transport)?
                .map_err(Error::History)
        })
    }
}
