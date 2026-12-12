//! 来源目录只附带有限展示头，正文继续按独立块读取。
use super::*;
use crate::{Message, SourceRef};

pub(super) fn encode(
    source: &SourceRef,
    message: &Message,
    limit: usize,
) -> HistoryResult<Vec<u8>> {
    #[derive(serde::Serialize)]
    struct Stored<'a> {
        #[serde(flatten)]
        source: &'a SourceRef,
        presentation: magumu_session_api::history::HistoryPresentation,
    }
    chunks::bounded_json(
        &Stored {
            source,
            presentation:
                magumu_session_api::history::HistoryPresentation::from_message(
                    message,
                ),
        },
        limit,
    )
}
