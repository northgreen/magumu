use super::accounting::{HeapSize, body_cursor_heap, metadata_heap};
use super::{BodyPosition, Error, Request};
use magumu_session_api::history::{
    BodyField, BodyPage, FrozenView, MessageMetadata, MetadataPage,
    MetadataWindow, PageBudget,
};

#[derive(Debug)]
pub(super) enum Metadata {
    Directory(MetadataPage),
    Window(MetadataWindow),
}

impl Metadata {
    pub(super) fn items(&self) -> &[MessageMetadata] {
        match self {
            Self::Directory(page) => &page.items,
            Self::Window(page) => &page.items,
        }
    }

    fn encoded_bytes(&self) -> usize {
        match self {
            Self::Directory(page) => page.bytes,
            Self::Window(page) => page.bytes,
        }
    }

    fn check(
        &self,
        view: &FrozenView,
        request: &Request,
        budget: PageBudget,
    ) -> Result<(), Error> {
        let items = self.items();
        if items.len() > budget.items
            || self.encoded_bytes() > budget.bytes
            || items
                .windows(2)
                .any(|pair| pair[0].ordinal >= pair[1].ordinal)
        {
            return Err(Error::InvalidPage);
        }
        match (self, request) {
            (Self::Directory(page), Request::Directory { after }) => {
                if items.iter().any(|m| after.is_some_and(|a| m.ordinal <= a))
                    || page.next.as_ref().is_some_and(|next| {
                        next.view != *view
                            || items
                                .last()
                                .is_none_or(|m| m.ordinal != next.after_ordinal)
                    })
                {
                    return Err(Error::InvalidPage);
                }
            }
            (Self::Window(page), Request::Window { anchor, backwards }) => {
                if items.iter().any(|m| {
                    anchor.is_some_and(|a| {
                        if *backwards {
                            m.ordinal >= a
                        } else {
                            m.ordinal <= a
                        }
                    })
                }) || page.continuation.is_some_and(|next| {
                    let edge = if *backwards {
                        items.first()
                    } else {
                        items.last()
                    };
                    edge.is_none_or(|m| m.ordinal != next)
                }) {
                    return Err(Error::InvalidPage);
                }
            }
            _ => return Err(Error::InvalidPage),
        }
        Ok(())
    }
}

impl HeapSize for Metadata {
    fn heap_bytes(&self) -> usize {
        match self {
            Self::Directory(page) => metadata_heap(&page.items).saturating_add(
                page.next.as_ref().map_or(0, |cursor| {
                    super::accounting::view_heap(&cursor.view)
                }),
            ),
            Self::Window(page) => metadata_heap(&page.items),
        }
    }
}

#[derive(Debug)]
pub(super) struct BodyChunk {
    pub(super) message: u64,
    pub(super) start: BodyPosition,
    pub(super) page: BodyPage,
}

impl BodyChunk {
    pub(super) fn end(&self) -> Result<u64, Error> {
        self.start
            .offset
            .checked_add(self.page.bytes.len() as u64)
            .ok_or(Error::OffsetOverflow)
    }

    pub(super) fn next(&self) -> Result<Option<BodyPosition>, Error> {
        let offset = self.end()?;
        Ok(self.page.next.as_ref().map(|cursor| BodyPosition {
            cursor: Some(cursor.clone()),
            offset,
        }))
    }

    fn check(
        &self,
        view: &FrozenView,
        budget: PageBudget,
    ) -> Result<(), Error> {
        self.start.check(view, self.message)?;
        self.end()?;
        if self.page.bytes.len() > budget.bytes
            || std::str::from_utf8(&self.page.bytes).is_err()
        {
            return Err(Error::InvalidPage);
        }
        if let Some(next) = &self.page.next {
            let start = self.start.cursor.as_ref().map_or(0, |c| c.next_chunk);
            if next.view != *view
                || next.message != self.message
                || next.field != BodyField::Content
                || next.next_chunk <= start
                || self.page.bytes.is_empty()
            {
                return Err(Error::InvalidPage);
            }
        }
        Ok(())
    }
}

impl HeapSize for BodyChunk {
    fn heap_bytes(&self) -> usize {
        self.page
            .bytes
            .capacity()
            .saturating_add(body_cursor_heap(self.start.cursor.as_ref()))
            .saturating_add(body_cursor_heap(self.page.next.as_ref()))
    }
}

#[derive(Debug)]
pub(super) enum Page {
    Metadata(Metadata),
    Body(BodyChunk),
}

impl Page {
    pub(super) fn check(
        &self,
        view: &FrozenView,
        request: &Request,
        budget: PageBudget,
    ) -> Result<(), Error> {
        match self {
            Self::Metadata(page) => page.check(view, request, budget),
            Self::Body(page) => page.check(view, budget),
        }
    }
}
