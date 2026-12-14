use super::{BodyPosition, Error};
use magumu_session_api::history::{BodyCursor, MessageMetadata};
use magumu_session_api::{SourcePart, SourceRef};

/// 稳定的原文阅读位置，跨补页和布局重建保持身份。
#[derive(Clone, Debug)]
pub struct SourceAnchor {
    /// 原始来源身份，包含稳定 message、part 和调用锚点。
    pub source: SourceRef,
    /// 相对于该消息 Content 的 UTF-8 字节偏移。
    pub body_offset: u64,
    /// 锚点在可见屏幕内的行位置，用于恢复阅读对齐。
    pub screen_row: u16,
    /// 仅用于索引 seek 的辅助顺序位置。
    pub ordinal: u64,
}

impl PartialEq for SourceAnchor {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source
            && self.body_offset == other.body_offset
            && self.screen_row == other.screen_row
    }
}
impl Eq for SourceAnchor {}

/// renderer 本帧借用的来源元数据及单页正文。
///
/// 切换页面或关闭窗口前结束借用，缓存即可立即释放原页。
#[derive(Clone, Copy, Debug)]
pub struct SourceSlice<'a> {
    /// 来源目录条目，供角色、工具和来源关联使用。
    pub metadata: &'a MessageMetadata,
    /// 当前 Content 页的原始 UTF-8 字节。
    pub bytes: &'a [u8],
    /// 当前页的起始服务游标。
    pub cursor: Option<&'a BodyCursor>,
    /// 下一页的服务游标。
    pub next: Option<&'a BodyCursor>,
    /// 当前页相对于该消息 Content 的字节偏移。
    pub body_offset: u64,
}

impl SourceSlice<'_> {
    /// 由页内 UTF-8 位置构造来源锚点，screen_row 是屏幕内相对行。
    pub fn anchor(
        &self,
        local_offset: usize,
        screen_row: u16,
    ) -> Result<SourceAnchor, Error> {
        let text =
            std::str::from_utf8(self.bytes).map_err(|_| Error::InvalidPage)?;
        if !text.is_char_boundary(local_offset) {
            return Err(Error::InvalidPosition);
        }
        let body_offset = self
            .body_offset
            .checked_add(local_offset as u64)
            .ok_or(Error::OffsetOverflow)?;
        let mut source = self.metadata.source.clone();
        source.part = SourcePart::Content;
        Ok(SourceAnchor {
            source,
            body_offset,
            screen_row,
            ordinal: self.metadata.ordinal,
        })
    }

    /// 已知的当前页起点，可用于反向翻阅时重用原页。
    pub fn position(&self) -> BodyPosition {
        BodyPosition {
            cursor: self.cursor.cloned(),
            offset: self.body_offset,
        }
    }

    /// 已知的下一页起点，正文偏移仅累加页大小。
    pub fn next_position(&self) -> Result<Option<BodyPosition>, Error> {
        let offset = self
            .body_offset
            .checked_add(self.bytes.len() as u64)
            .ok_or(Error::OffsetOverflow)?;
        Ok(self.next.map(|cursor| BodyPosition {
            cursor: Some(cursor.clone()),
            offset,
        }))
    }
}

/// Stable layout identity within one bound conversation buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct HistoryLine {
    pub message: u64,
    pub digest: u64,
    pub part: HistoryLinePart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum HistoryLinePart {
    Heading,
    Body(u64),
    Formatted(usize),
    Footer(usize),
}
