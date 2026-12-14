use super::cache::{BodyChunk, Metadata, Page};
use super::types::PageId;
use super::{Error, Provider, Request};
use magumu_session_api::history::{FrozenView, MetadataCursor, PageBudget};

/// 可跨调度队列传递的工作项；只持读取 DTO 和窗口票据。
#[derive(Debug)]
pub struct Job {
    pub(super) id: PageId,
    pub(super) binding: u64,
    pub(super) view: FrozenView,
    pub(super) request: Request,
    pub(super) budget: PageBudget,
}

/// 异步读取结果；完成时由缓存核对原票据及代次。
#[derive(Debug)]
pub struct Completion {
    pub(super) id: PageId,
    pub(super) binding: u64,
    pub(super) page: Result<Page, Error>,
}

impl Job {
    /// 原始窗口绑定、代次和等待票据。
    pub fn identity(&self) -> (u64, u64, PageId) {
        (self.binding, self.id.generation, self.id)
    }

    /// 本次被冻结的读取视图。
    pub fn view(&self) -> &FrozenView {
        &self.view
    }

    /// 本次读取的来源位置。
    pub fn request(&self) -> &Request {
        &self.request
    }

    /// 服务端条目及载荷上限。
    pub fn budget(&self) -> PageBudget {
        self.budget
    }

    /// 在绘制之外执行真实受管分页，结果保留原窗口票据。
    pub async fn execute(self, provider: &dyn Provider) -> Completion {
        let page = self.fetch(provider).await;
        Completion {
            id: self.id,
            binding: self.binding,
            page,
        }
    }

    async fn fetch(&self, provider: &dyn Provider) -> Result<Page, Error> {
        let page = match &self.request {
            Request::Directory { after } => {
                let cursor = after.map(|after_ordinal| MetadataCursor {
                    view: self.view.clone(),
                    after_ordinal,
                });
                let page = provider
                    .directory(self.view.clone(), cursor, self.budget)
                    .await?;
                Page::Metadata(Metadata::Directory(page))
            }
            Request::Window { anchor, backwards } => {
                let page = provider
                    .window(self.view.clone(), *anchor, *backwards, self.budget)
                    .await?;
                Page::Metadata(Metadata::Window(page))
            }
            Request::BodyBefore {
                message,
                before_chunk,
            } => {
                let page = provider
                    .read_before(
                        self.view.clone(),
                        *message,
                        *before_chunk,
                        self.budget,
                    )
                    .await?;
                if page.next.as_ref().map(|cursor| cursor.next_chunk)
                    != *before_chunk
                {
                    return Err(Error::InvalidPage);
                }
                Page::Body(BodyChunk {
                    message: *message,
                    start: super::BodyPosition::from_chunk(
                        self.view.clone(),
                        *message,
                        page.start_chunk,
                        page.start_byte,
                    ),
                    page: magumu_session_api::history::BodyPage {
                        bytes: page.bytes,
                        next: page.next,
                    },
                })
            }
            Request::Body { message, position } => {
                let page = provider
                    .read(
                        self.view.clone(),
                        *message,
                        position.cursor.clone(),
                        self.budget,
                    )
                    .await?;
                Page::Body(BodyChunk {
                    message: *message,
                    start: position.clone(),
                    page,
                })
            }
        };
        page.check(&self.view, &self.request, self.budget)?;
        Ok(page)
    }
}
