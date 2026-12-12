use super::cache::{BodyChunk, Metadata};
use super::storage::{Flight, Node};
use super::{Area, Error, Job, Request};
use magumu_session_api::{SourceRef, history::*};
use std::mem::size_of;

pub(super) trait HeapSize {
    fn heap_bytes(&self) -> usize;
}

pub(super) fn view_heap(view: &FrozenView) -> usize {
    view.scope
        .project
        .capacity()
        .saturating_add(view.binding.capacity())
}

pub(super) fn body_cursor_heap(cursor: Option<&BodyCursor>) -> usize {
    cursor.map_or(0, |cursor| view_heap(&cursor.view))
}

fn source_heap(source: &SourceRef) -> usize {
    source.project.id.capacity().saturating_add(
        source
            .call
            .as_ref()
            .map_or(0, |call| call.provider_id.capacity()),
    )
}

pub(super) fn metadata_heap(items: &Vec<MessageMetadata>) -> usize {
    items.iter().fold(
        items
            .capacity()
            .saturating_mul(size_of::<MessageMetadata>()),
        |total, item| {
            let presentation = item.presentation.as_ref().map_or(0, |head| {
                head.role.capacity().saturating_add(
                    head.call_id.as_ref().map_or(0, String::capacity),
                )
            });
            total
                .saturating_add(source_heap(&item.source))
                .saturating_add(presentation)
        },
    )
}

/// 为 Job、服务调用 DTO 和最大返回页同时预留，缓存按实际容量接纳。
pub(super) fn reservation(
    view: &FrozenView,
    request: &Request,
    budget: PageBudget,
) -> Result<usize, Error> {
    if budget.items == 0 || budget.bytes == 0 {
        return Err(Error::InvalidBudget);
    }
    let dynamic = request_heap(request)
        .checked_add(view_heap(view))
        .and_then(|bytes| bytes.checked_mul(2))
        .ok_or(Error::InvalidBudget)?;
    let overhead = size_of::<Flight>()
        .checked_add(size_of::<Job>())
        .and_then(|bytes| bytes.checked_add(dynamic))
        .and_then(|bytes| bytes.checked_add(view_heap(view)))
        .ok_or(Error::InvalidBudget)?;
    let page = match request.key().area() {
        Area::Metadata => budget
            .items
            .checked_mul(size_of::<MessageMetadata>())
            .and_then(|bytes| bytes.checked_add(size_of::<Node<Metadata>>()))
            .and_then(|bytes| bytes.checked_add(view_heap(view))),
        Area::Body => Some(size_of::<Node<BodyChunk>>())
            .and_then(|bytes| bytes.checked_add(dynamic)),
    }
    .ok_or(Error::InvalidBudget)?;
    overhead
        .checked_add(page)
        .and_then(|bytes| bytes.checked_add(budget.bytes))
        .ok_or(Error::InvalidBudget)
}

fn request_heap(request: &Request) -> usize {
    match request {
        Request::Body { position, .. } => {
            body_cursor_heap(position.cursor.as_ref())
        }
        _ => 0,
    }
}
