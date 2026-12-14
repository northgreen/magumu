//! 历史消费者先取得实时读取凭据，每个正文页交付前再次核验。
use crate::history::*;
use crate::history_access::{HistoryReadCheck, HistoryReadGrant};
use crate::{Application, Error, LocalFuture, Result, SourceEntry};
use composition_compat::component_interface;
use std::rc::Rc;

/// 可信宿主读取历史的实时核验接口。
pub const INTERFACE: &str = "agent.history_access/v1";

/// 原单写者提供的实时来源核验能力。
pub trait Backend {
    /// 验证当前会话、修订及来源可见性。
    fn check(
        &self,
        request: HistoryReadCheck,
    ) -> LocalFuture<Result<HistoryReadGrant>>;
}

/// 公共合同只委托原运行权威。
pub struct Service {
    backend: Rc<dyn Backend>,
}
impl Service {
    /// 绑定共享单写者。
    pub fn new(backend: Rc<dyn Backend>) -> Self {
        Self { backend }
    }
}

#[component_interface(
    namespace = "agent",
    name = "history_access",
    version = 1
)]
impl Service {
    /// 校验结果保持明确的业务错误。
    pub async fn check(
        &self,
        request: HistoryReadCheck,
    ) -> composition_compat::Result<Result<HistoryReadGrant>> {
        Ok(self.backend.check(request).await)
    }
}

/// 冻结持久水位与实时会话身份共同约束读取。
#[derive(Clone, Debug)]
pub struct ReadView {
    /// 原运行权威返回的当前身份。
    pub grant: HistoryReadGrant,
    /// 同会话持久历史的固定视图。
    pub history: FrozenView,
}

/// 应用级历史读取门面；每次核验复用原 Application。
#[derive(Clone)]
pub struct Client {
    application: Application,
    storage: super::history::Client,
}
impl Client {
    /// 绑定已装配的原应用。
    pub fn new(application: Application) -> Self {
        Self {
            storage: super::history::Client::new(application.clone()),
            application,
        }
    }

    /// 取得当前 Agent 的固定历史视图，并在 I/O 后核验一次身份。
    pub async fn latest(&self, agent: u64) -> Result<HistoryResult<ReadView>> {
        let grant = self
            .check(HistoryReadCheck {
                agent,
                expected: None,
                sources: Vec::new(),
            })
            .await?;
        let history = self
            .storage
            .latest(HistoryScope {
                project: grant.project.clone(),
                session: grant.session,
            })
            .await?;
        let history = match history {
            Ok(view) => view,
            Err(error) => return Ok(Err(error)),
        };
        self.recheck(&grant, Vec::new()).await?;
        Ok(Ok(ReadView { grant, history }))
    }

    /// 有界目录按顺序定位，页面涉及的每个来源都再次检查。
    pub async fn window(
        &self,
        view: &ReadView,
        anchor: Option<u64>,
        backwards: bool,
        budget: PageBudget,
    ) -> Result<HistoryResult<MetadataWindow>> {
        self.recheck(&view.grant, Vec::new()).await?;
        let result = self
            .storage
            .window(view.history.clone(), anchor, backwards, budget)
            .await?;
        if let Ok(page) = &result {
            let sources = page
                .items
                .iter()
                .map(|item| {
                    Ok(SourceEntry {
                        reference: item.source.clone(),
                        ordinal: usize::try_from(item.ordinal).map_err(
                            |_| {
                                Error::InvalidArguments(
                                    "来源顺序超过平台范围".into(),
                                )
                            },
                        )?,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            self.recheck(&view.grant, sources).await?;
        }
        Ok(result)
    }

    /// 正文在实际读取前后分别核验，撤权后的结果保持在调用内部释放。
    pub async fn read(
        &self,
        view: &ReadView,
        source: SourceEntry,
        field: BodyField,
        cursor: Option<BodyCursor>,
        budget: PageBudget,
    ) -> Result<HistoryResult<BodyPage>> {
        self.recheck(&view.grant, vec![source.clone()]).await?;
        let result = self
            .storage
            .read(
                view.history.clone(),
                source.reference.message,
                field,
                cursor,
                budget,
            )
            .await?;
        self.recheck(&view.grant, vec![source]).await?;
        Ok(result)
    }

    /// Read the Content tail (`None`) or end strictly before `before_chunk`.
    /// The live grant and source are checked before I/O and before delivery.
    pub async fn read_content_before(
        &self,
        view: &ReadView,
        source: SourceEntry,
        before_chunk: Option<u64>,
        budget: PageBudget,
    ) -> Result<HistoryResult<ContentPage>> {
        self.recheck(&view.grant, vec![source.clone()]).await?;
        if view.history.scope.project != view.grant.project
            || view.history.scope.session != view.grant.session
        {
            return Ok(Err(HistoryError::InvalidCursor));
        }
        let result = self
            .storage
            .read_content_before(
                view.history.clone(),
                source.reference.message,
                before_chunk,
                budget,
            )
            .await?;
        self.recheck(&view.grant, vec![source]).await?;
        Ok(result)
    }

    /// 复核已缓存页的当前来源授权，无需重新读取正文。
    pub async fn recheck(
        &self,
        grant: &HistoryReadGrant,
        sources: Vec<SourceEntry>,
    ) -> Result<()> {
        self.check(HistoryReadCheck {
            agent: grant.agent,
            expected: Some(grant.clone()),
            sources,
        })
        .await?;
        Ok(())
    }

    async fn check(
        &self,
        request: HistoryReadCheck,
    ) -> Result<HistoryReadGrant> {
        let scope = self
            .application
            .scope("history.authorized.read", vec![INTERFACE.into()])
            .await
            .map_err(bridge)?;
        let result = async {
            let context = scope.context();
            let object = context.require_object(INTERFACE).await?;
            ServiceClient::new(object, context)?.check(request).await
        }
        .await
        .map_err(bridge);
        let cleanup = scope.close().await.map_err(bridge);
        let value = result??;
        cleanup?;
        Ok(value)
    }
}

fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("历史来源核验调用失败：{error}"))
}
