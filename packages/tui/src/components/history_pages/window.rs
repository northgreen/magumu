//! Build a bounded, chronological history window around the requested edge.
use super::authorized::Authorized;
use super::loading::{Loaded, current, fetch};
use super::*;
use crate::history_pages::{BodyPosition, Error, Provider, Request};
use magumu_session_api::{SourceEntry, history::PageBudget};
use unicode_width::UnicodeWidthStr;

const MAX_SLICES: usize = 16;
const MAX_BYTES: usize = 128 * 1024;
const BODY: PageBudget = PageBudget {
    items: 16,
    bytes: 64 * 1024,
};

pub(super) async fn load(
    state: &Rc<RefCell<Ui>>,
    buffer: BufferId,
    epoch: u64,
    intent: Intent,
    provider: &Authorized,
) -> Result<Loaded, Error> {
    let fresh = intent.fresh();
    let backwards = matches!(
        intent,
        Intent::Tail | Intent::Refresh | Intent::Adjacent(true)
    );
    if fresh {
        let scope = current(&mut state.borrow_mut(), buffer, epoch)?
            .scope
            .clone();
        let view = provider.latest(scope).await?;
        current(&mut state.borrow_mut(), buffer, epoch)?.candidate =
            Some(HistoryPages::new(LIMITS, buffer.0, view)?);
    }
    let (size, previous) = {
        let mut ui = state.borrow_mut();
        let c = current(&mut ui, buffer, epoch)?;
        (c.size, c.visible.clone())
    };
    let (visible, intent) = if matches!(intent, Intent::Recheck) {
        (previous, intent)
    } else {
        let reader = Reader {
            state,
            buffer,
            epoch,
            provider,
            fresh,
        };
        let mut visible = reader.fill(size, &previous, backwards).await?;
        let intent = if fresh {
            intent
        } else {
            let empty = visible.slices.is_empty();
            visible = reader.extend(previous, visible, backwards)?;
            if empty { Intent::Recheck } else { intent }
        };
        (visible, intent)
    };
    let sources = {
        let mut ui = state.borrow_mut();
        let cache = current(&mut ui, buffer, epoch)?.read_cache(fresh)?;
        visible
            .slices
            .iter()
            .map(|id| {
                let slice = cache.slice(id.metadata, id.body)?;
                Ok(SourceEntry {
                    reference: slice.metadata.source.clone(),
                    ordinal: usize::try_from(slice.metadata.ordinal)
                        .map_err(|_| Error::OffsetOverflow)?,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?
    };
    provider.confirm_sources(sources).await?;
    Ok(Loaded {
        visible,
        fresh,
        intent,
    })
}

enum BodyRead {
    Before(Option<u64>),
    Forward(BodyPosition),
}

struct Reader<'a> {
    state: &'a Rc<RefCell<Ui>>,
    buffer: BufferId,
    epoch: u64,
    provider: &'a Authorized,
    fresh: bool,
}

impl Reader<'_> {
    fn cache<T>(
        &self,
        use_cache: impl FnOnce(&HistoryPages) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut ui = self.state.borrow_mut();
        use_cache(
            current(&mut ui, self.buffer, self.epoch)?
                .read_cache(self.fresh)?,
        )
    }

    async fn fetch(
        &self,
        request: Request,
        budget: PageBudget,
    ) -> Result<PageId, Error> {
        fetch(
            self.state,
            self.buffer,
            self.epoch,
            request,
            self.provider,
            self.fresh,
            budget,
        )
        .await
    }

    async fn fill(
        &self,
        size: Size,
        previous: &Visible,
        backwards: bool,
    ) -> Result<Visible, Error> {
        let edge = (!self.fresh).then(|| previous.edge(backwards)).flatten();
        let mut visible = Visible::default();
        let mut rows = 0;
        let mut bytes = 0;
        let mut cursor = edge;
        let mut more = true;
        // Leave room for the reader to keep scrolling during the next fetch.
        while visible.slices.len() < MAX_SLICES
            && rows < usize::from(size.height).max(1) * 3
            && bytes <= MAX_BYTES - BODY.bytes
        {
            let Some(id) = self.step(cursor, backwards).await? else {
                more = false;
                break;
            };
            let (height, length) = self.cache(|cache| {
                let slice = cache.slice(id.metadata, id.body)?;
                let text = std::str::from_utf8(slice.bytes)
                    .map_err(|_| Error::InvalidPage)?;
                // A conservative screen estimate leaves room for card chrome.
                let width = usize::from(size.width.saturating_sub(2).max(1));
                let rows = text
                    .lines()
                    .map(|line| line.width().div_ceil(width).max(1))
                    .sum::<usize>();
                Ok((rows + 1, slice.bytes.len()))
            })?;
            rows += height;
            bytes += length;
            visible.slices.push(id);
            cursor = Some(id);
        }
        if backwards {
            if !self.fresh {
                visible.edges.newer = true;
            } else if let Some(last) = visible.slices.first() {
                visible.edges.newer = self.cache(|cache| {
                    Ok(cache.next_body_position(last.body)?.is_some())
                })?;
            }
            visible.edges.older = more;
            if more && let Some(first) = visible.slices.last() {
                visible.edges.older = self.cache(|cache| {
                    let slice = cache.slice(first.metadata, first.body)?;
                    Ok(slice.body_offset > 0 || slice.metadata.ordinal > 0)
                })?;
            }
            if cursor != edge {
                visible.slices.reverse();
            }
        } else {
            visible.edges.older = !self.fresh;
            visible.edges.newer = more;
        }
        Ok(visible)
    }

    fn extend(
        &self,
        previous: Visible,
        adjacent: Visible,
        backwards: bool,
    ) -> Result<Visible, Error> {
        let (mut slices, mut older, mut newer) = if backwards {
            let mut slices = adjacent.slices;
            slices.extend(previous.slices);
            (slices, adjacent.edges.older, previous.edges.newer)
        } else {
            let mut slices = previous.slices;
            slices.extend(adjacent.slices);
            (slices, previous.edges.older, adjacent.edges.newer)
        };
        self.cache(|cache| {
            let lengths = slices
                .iter()
                .map(|id| Ok(cache.slice(id.metadata, id.body)?.bytes.len()))
                .collect::<Result<Vec<_>, Error>>()?;
            let mut bytes = lengths.iter().sum::<usize>();
            let mut range = 0..slices.len();
            // Keep the join and evict at the edge opposite the navigation.
            while range.len() > MAX_SLICES * 2 || bytes > MAX_BYTES * 2 {
                if backwards {
                    range.end -= 1;
                    bytes -= lengths[range.end];
                    newer = true;
                } else {
                    bytes -= lengths[range.start];
                    range.start += 1;
                    older = true;
                }
            }
            slices.truncate(range.end);
            slices.drain(..range.start);
            Ok(Visible {
                slices,
                edges: Edges { older, newer },
            })
        })
    }

    async fn step(
        &self,
        edge: Option<SliceId>,
        backwards: bool,
    ) -> Result<Option<SliceId>, Error> {
        if let Some(edge) = edge {
            let (position, before) = self.cache(|cache| {
                let position = cache.body_position(edge.body)?;
                if backwards {
                    return Ok((None, position.cursor().map(|c| c.next_chunk)));
                }
                Ok((cache.next_body_position(edge.body)?, None))
            })?;
            if let Some(chunk) = before {
                return self
                    .body(edge.metadata, BodyRead::Before(Some(chunk)))
                    .await;
            }
            if let Some(position) = position {
                return self
                    .body(edge.metadata, BodyRead::Forward(position))
                    .await;
            }
        }
        let anchor = edge
            .map(|id| {
                self.cache(|cache| {
                    Ok(cache.slice(id.metadata, id.body)?.metadata.ordinal)
                })
            })
            .transpose()?;
        let metadata = self
            .fetch(
                Request::Window { anchor, backwards },
                PageBudget {
                    items: 1,
                    bytes: 16 * 1024,
                },
            )
            .await?;
        let read = if backwards {
            BodyRead::Before(None)
        } else {
            BodyRead::Forward(BodyPosition::start())
        };
        self.body(metadata, read).await
    }

    async fn body(
        &self,
        metadata: PageId,
        read: BodyRead,
    ) -> Result<Option<SliceId>, Error> {
        let message = self.cache(|cache| {
            self.provider.select(cache.metadata(metadata)?.first())
        })?;
        let Some(message) = message else {
            return Ok(None);
        };
        let request = match read {
            BodyRead::Before(before_chunk) => Request::BodyBefore {
                message,
                before_chunk,
            },
            BodyRead::Forward(position) => Request::Body { message, position },
        };
        let body = self.fetch(request, BODY).await?;
        Ok(Some(SliceId { metadata, body }))
    }
}
