use super::cache::Metadata;
use super::{BodyPosition, Error, HistoryPages, PageId, Request, SourceSlice};
use magumu_session_api::history::MessageMetadata;

impl HistoryPages {
    /// 借用有界目录条目；每个条目保留稳定来源身份及辅助 ordinal。
    pub fn metadata(&self, id: PageId) -> Result<&[MessageMetadata], Error> {
        self.metadata
            .get(id)
            .map(Metadata::items)
            .ok_or(Error::MissingPage)
    }

    /// 沿原查询方向续读，尾页返回 None。
    pub fn continuation(&self, id: PageId) -> Result<Option<Request>, Error> {
        let page = self.metadata.get(id).ok_or(Error::MissingPage)?;
        Ok(match page {
            Metadata::Directory(page) => {
                page.next.as_ref().map(|cursor| Request::Directory {
                    after: Some(cursor.after_ordinal),
                })
            }
            Metadata::Window(page) => {
                page.continuation.map(|anchor| Request::Window {
                    anchor: Some(anchor),
                    backwards: self.metadata_direction(id),
                })
            }
        })
    }

    /// 通过目录页的首尾顺序位置直接翻阅相邻窗口。
    pub fn adjacent(
        &self,
        id: PageId,
        backwards: bool,
    ) -> Result<Option<Request>, Error> {
        let items = self.metadata(id)?;
        let edge = if backwards {
            items.first()
        } else {
            items.last()
        };
        Ok(edge.map(|item| Request::Window {
            anchor: Some(item.ordinal),
            backwards,
        }))
    }

    /// 借用一个来源及其当前正文页，供 renderer 构造局部布局。
    pub fn slice(
        &self,
        metadata: PageId,
        body: PageId,
    ) -> Result<SourceSlice<'_>, Error> {
        let body = self.bodies.get(body).ok_or(Error::MissingPage)?;
        let metadata = self
            .metadata(metadata)?
            .iter()
            .find(|item| item.source.message == body.message)
            .ok_or(Error::MissingPage)?;
        Ok(SourceSlice {
            metadata,
            bytes: &body.page.bytes,
            cursor: body.start.cursor.as_ref(),
            next: body.page.next.as_ref(),
            body_offset: body.start.offset,
        })
    }

    /// 返回已缓存正文页的精确起点，可重读已知位置。
    pub fn body_position(&self, id: PageId) -> Result<BodyPosition, Error> {
        self.bodies
            .get(id)
            .map(|body| body.start.clone())
            .ok_or(Error::MissingPage)
    }

    /// 重用仍驻留的前一正文页；冷位置缺失通过明确错误交给查询层处理。
    pub fn previous_body_position(
        &self,
        id: PageId,
    ) -> Result<BodyPosition, Error> {
        let current = self.bodies.get(id).ok_or(Error::MissingPage)?;
        self.bodies
            .find_value(|page| {
                page.message == current.message
                    && page.end().is_ok_and(|end| end == current.start.offset)
            })
            .map(|page| page.start.clone())
            .ok_or(Error::MissingPage)
    }

    /// 返回单页续读位置；历史正文始终以独立片段保留。
    pub fn next_body_position(
        &self,
        id: PageId,
    ) -> Result<Option<BodyPosition>, Error> {
        self.bodies.get(id).ok_or(Error::MissingPage)?.next()
    }

    fn metadata_direction(&self, id: PageId) -> bool {
        matches!(
            self.metadata.key(id),
            Some(super::requests::Key::Window(_, true,))
        )
    }
}
