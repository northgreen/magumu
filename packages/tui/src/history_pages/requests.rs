use super::{Area, Error, SourceAnchor};
use magumu_session_api::history::{BodyCursor, BodyField, FrozenView};

/// 已知正文页的精确起点；续读位置由已完成页面签发。
#[derive(Clone, Debug, Default)]
pub struct BodyPosition {
    pub(super) cursor: Option<BodyCursor>,
    pub(super) offset: u64,
}

impl BodyPosition {
    /// 从原始 Content 开头读取。
    pub fn start() -> Self {
        Self::default()
    }

    /// 相对于原始 Content 的 UTF-8 字节偏移。
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// 原样传递给历史服务的页起始游标。
    pub fn cursor(&self) -> Option<&BodyCursor> {
        self.cursor.as_ref()
    }

    pub(super) fn check(
        &self,
        view: &FrozenView,
        message: u64,
    ) -> Result<(), Error> {
        match &self.cursor {
            Some(cursor)
                if cursor.view == *view
                    && cursor.message == message
                    && cursor.field == BodyField::Content
                    && cursor.next_chunk > 0
                    && self.offset > 0 =>
            {
                Ok(())
            }
            None if self.offset == 0 => Ok(()),
            _ => Err(Error::InvalidPosition),
        }
    }
}

/// 有界读取的纯数据请求，正文固定使用 Content 表示。
#[derive(Clone, Debug)]
pub enum Request {
    /// 键集目录页，用于目录列表及已知位置续读。
    Directory {
        /// 排他来源顺序位置；None 从首部读取。
        after: Option<u64>,
    },
    /// 直接通过索引定位，返回条目保持正序。
    Window {
        /// 排他来源顺序位置；None 由方向选择首部或尾部。
        anchor: Option<u64>,
        /// 向较旧来源读取。
        backwards: bool,
    },
    /// 单条消息当前所需的 Content 片段。
    Body {
        /// 原文持久消息身份。
        message: u64,
        /// 当前页的已知起点。
        position: BodyPosition,
    },
    /// Content ending immediately before the selected chunk, or at EOF.
    BodyBefore {
        message: u64,
        before_chunk: Option<u64>,
    },
}

impl Request {
    /// 直接定位尾部元数据，读取量与归档历史长度无关。
    pub fn tail() -> Self {
        Self::Window {
            anchor: None,
            backwards: true,
        }
    }

    /// 利用辅助 ordinal 直接定位包含指定来源的正向窗口。
    pub fn around(anchor: &SourceAnchor) -> Self {
        Self::Window {
            anchor: anchor.ordinal.checked_sub(1),
            backwards: false,
        }
    }

    pub(super) fn key(&self) -> Key {
        match self {
            Self::Directory { after } => Key::Directory(*after),
            Self::Window { anchor, backwards } => {
                Key::Window(*anchor, *backwards)
            }
            Self::BodyBefore {
                message,
                before_chunk,
            } => Key::BodyBefore(*message, *before_chunk),
            Self::Body { message, position } => Key::Body {
                message: *message,
                chunk: position.cursor.as_ref().map_or(0, |c| c.next_chunk),
                offset: position.offset,
            },
        }
    }

    pub(super) fn check(&self, view: &FrozenView) -> Result<(), Error> {
        match self {
            Self::Body { message, position } => position.check(view, *message),
            _ => Ok(()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Key {
    Directory(Option<u64>),
    Window(Option<u64>, bool),
    BodyBefore(u64, Option<u64>),
    Body {
        message: u64,
        chunk: u64,
        offset: u64,
    },
}

impl Key {
    pub(super) fn area(self) -> Area {
        match self {
            Self::Body { .. } | Self::BodyBefore(..) => Area::Body,
            _ => Area::Metadata,
        }
    }
}

impl BodyPosition {
    pub(super) fn from_chunk(
        view: FrozenView,
        message: u64,
        chunk: u64,
        offset: u64,
    ) -> Self {
        let cursor = (chunk != 0).then_some(BodyCursor {
            view,
            message,
            field: BodyField::Content,
            next_chunk: chunk,
        });
        Self { cursor, offset }
    }
}
