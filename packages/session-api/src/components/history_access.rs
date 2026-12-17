//! 历史消费者先取得实时读取凭据，每个正文页交付前再次核验。
use crate::history::*;
use crate::history_access::{HistoryReadCheck, HistoryReadGrant};
use crate::source_work::OwnedSourceSegment;
use crate::{Application, Error, LocalFuture, Result, SourceEntry};
use composition_compat::component_interface;
use std::rc::Rc;

pub mod presentation;
pub mod tool;

/// 可信宿主读取历史的实时核验接口。
pub const INTERFACE: &str = "agent.history_access/v2";

/// 原单写者提供的实时来源核验能力。
pub trait Backend {
    /// Authorize a contiguous range and return its exact live source entries.
    fn check_range(
        &self,
        grant: HistoryReadGrant,
        start: usize,
        count: usize,
    ) -> LocalFuture<Result<Vec<SourceEntry>>>;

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
    version = 2
)]
impl Service {
    /// Resolve and authorize each live source in the given ordinal range.
    pub async fn check_range(
        &self,
        grant: HistoryReadGrant,
        start: usize,
        count: usize,
    ) -> composition_compat::Result<Result<Vec<SourceEntry>>> {
        Ok(self.backend.check_range(grant, start, count).await)
    }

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

impl ReadView {
    /// A storage cursor may only be used with the grant for its own session.
    fn matches_grant(&self) -> bool {
        self.history.scope.project == self.grant.project
            && self.history.scope.session == self.grant.session
    }
}

/// 应用级历史读取门面；每次核验复用原 Application。
#[derive(Clone)]
pub struct Client {
    application: Application,
    storage: super::history::Client,
}
impl Client {
    /// Resolve live sources, read a frozen prefix, and reauthorize delivery.
    pub async fn read_messages(
        &self,
        view: &ReadView,
        start: usize,
        budget: PageBudget,
    ) -> Result<HistoryResult<OwnedSourceSegment>> {
        if !view.matches_grant() {
            return Ok(Err(HistoryError::InvalidCursor));
        }
        if budget.items == 0
            || budget.items > MAX_MESSAGE_BATCH_ITEMS
            || budget.bytes == 0
            || budget.bytes > MAX_MESSAGE_BATCH_BYTES
            || start.checked_add(budget.items).is_none()
        {
            return Ok(Err(HistoryError::InvalidBudget));
        }
        let grant = view.grant.clone();
        let sources = self
            .query(move |client| async move {
                client.check_range(grant, start, budget.items).await
            })
            .await?;
        let result = self
            .storage
            .read_messages(view.history.clone(), sources.clone(), budget.bytes)
            .await;
        let delivered = match &result {
            Ok(Ok(page)) => {
                if page.start != start
                    || page.messages.len() != page.sources.len()
                    || page.sources.is_empty()
                    || !sources.starts_with(&page.sources)
                {
                    return Ok(Err(HistoryError::InvalidCursor));
                }
                page.sources.clone()
            }
            _ => sources,
        };
        self.recheck(&view.grant, delivered).await?;
        result
    }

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
        if !view.matches_grant() {
            return Ok(Err(HistoryError::InvalidCursor));
        }
        self.recheck(&view.grant, Vec::new()).await?;
        let mut result = self
            .storage
            .window(view.history.clone(), anchor, backwards, budget)
            .await?;
        if let Ok(page) = &mut result {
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
            let enriched = self
                .enrich_window(&view.grant, &sources, page, backwards, budget)
                .await?;
            self.recheck(&view.grant, sources).await?;
            if let Err(error) = enriched {
                return Ok(Err(error));
            }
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
        if !view.matches_grant() {
            return Ok(Err(HistoryError::InvalidCursor));
        }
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
        if !view.matches_grant() {
            return Ok(Err(HistoryError::InvalidCursor));
        }
        self.recheck(&view.grant, vec![source.clone()]).await?;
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

    /// 查询序列化 Message 的字节数，并在查询前后核验来源授权。
    pub async fn message_size(
        &self,
        view: &ReadView,
        source: SourceEntry,
    ) -> Result<HistoryResult<u64>> {
        if !view.matches_grant() {
            return Ok(Err(HistoryError::InvalidCursor));
        }
        self.recheck(&view.grant, vec![source.clone()]).await?;
        let result = self
            .storage
            .message_size(view.history.clone(), source.reference.message)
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
        self.query(move |client| async move { client.check(request).await })
            .await
    }

    async fn query<T, F, Fut>(&self, operation: F) -> Result<T>
    where
        F: FnOnce(ServiceClient) -> Fut,
        Fut:
            std::future::Future<Output = composition_compat::Result<Result<T>>>,
    {
        let scope = self
            .application
            .scope("history.authorized.read", vec![INTERFACE.into()])
            .await
            .map_err(bridge)?;
        let result = async {
            let context = scope.context();
            let object = context.require_object(INTERFACE).await?;
            operation(ServiceClient::new(object, context)?).await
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn foreign_view_is_rejected_before_contacting_the_host() {
        tokio::task::LocalSet::new()
            .run_until(reject_foreign_view())
            .await;
    }

    async fn reject_foreign_view() {
        let client = Client::new(Application::new());
        let view = ReadView {
            grant: HistoryReadGrant {
                agent: 1,
                session: 2,
                project: "project".into(),
                context_revision: 0,
                policy_revision: 0,
            },
            history: FrozenView {
                scope: HistoryScope {
                    project: "project".into(),
                    session: 3,
                },
                durable_waterline: 0,
                binding: vec![],
            },
        };
        let budget = PageBudget {
            items: 1,
            bytes: 1024,
        };
        let source = SourceEntry {
            reference: crate::SourceRef {
                project: crate::ProjectIdentity {
                    id: "project".into(),
                },
                session: 2,
                message: 1,
                digest: 0,
                part: crate::SourcePart::Content,
                call: None,
            },
            ordinal: 0,
        };
        assert!(matches!(
            client.window(&view, None, false, budget).await,
            Ok(Err(HistoryError::InvalidCursor))
        ));
        assert!(matches!(
            client
                .read(&view, source.clone(), BodyField::Message, None, budget)
                .await,
            Ok(Err(HistoryError::InvalidCursor))
        ));
        assert!(matches!(
            client.message_size(&view, source.clone()).await,
            Ok(Err(HistoryError::InvalidCursor))
        ));
        assert!(matches!(
            client
                .read_content_before(&view, source, None, budget)
                .await,
            Ok(Err(HistoryError::InvalidCursor))
        ));
    }
}
