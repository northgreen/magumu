//! Identify paged results without resolving modern records through snapshots.
use crate::components::document::ToolRef;
use crate::history_pages::{Error, SourceSlice};
use crate::state::Ui;
use magumu_session_api::history::HistoryPresentation;
use magumu_session_api::history_access::HistoryToolPresentation;
use magumu_session_api::{Id, SourceEntry, SourcePart, ToolExecution};
use std::{collections::BTreeMap, rc::Rc};

pub(crate) struct Presentation {
    pub(crate) run: Id,
    pub(crate) name: String,
    pub(crate) arguments: Option<serde_json::Value>,
}

pub(super) type Presentations = BTreeMap<u64, Rc<Presentation>>;

pub(super) fn bind_presentations(
    sources: Vec<SourceEntry>,
    records: Vec<Option<HistoryToolPresentation>>,
) -> Result<Presentations, Error> {
    if sources.len() != records.len() {
        return Err(Error::InvalidPage);
    }
    sources
        .into_iter()
        .zip(records)
        .filter_map(|(source, record)| {
            record.map(|record| bind_presentation(source, record))
        })
        .collect()
}

fn bind_presentation(
    source: SourceEntry,
    record: HistoryToolPresentation,
) -> Result<(u64, Rc<Presentation>), Error> {
    let result = source.reference;
    let owner = record.owner.reference;
    if owner.session != result.session
        || owner.project != result.project
        || result.call.is_none_or(|call| call.owner != owner.message)
    {
        return Err(Error::InvalidPage);
    }
    let arguments = record
        .arguments
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(|_| Error::InvalidPage)?;
    Ok((
        result.message,
        Rc::new(Presentation {
            run: record.run,
            name: record.name,
            arguments,
        }),
    ))
}

pub(crate) fn reference(
    slice: SourceSlice<'_>,
    header: &HistoryPresentation,
) -> Option<ToolRef> {
    if header.role != "tool"
        || slice.metadata.source.part != SourcePart::Message
    {
        return None;
    }
    let anchor = slice.metadata.source.call.as_ref()?;
    let call = header.call_id.as_ref()?;
    let run = header.run?;
    (call == &anchor.provider_id
        && anchor.owner < slice.metadata.source.message)
        .then(|| ToolRef {
            run,
            call: call.clone(),
        })
}

pub(super) fn source(slice: SourceSlice<'_>) -> Option<SourceEntry> {
    Some(SourceEntry {
        reference: slice.metadata.source.clone(),
        ordinal: usize::try_from(slice.metadata.ordinal).ok()?,
    })
}

fn fits_preview(execution: &ToolExecution) -> bool {
    struct Budget(usize);
    impl std::io::Write for Budget {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.checked_sub(bytes.len()).ok_or_else(|| {
                std::io::Error::from(std::io::ErrorKind::WriteZero)
            })?;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    serde_json::to_writer(Budget(4096), execution).is_ok()
}

pub(crate) fn legacy_execution<'a>(
    ui: &'a Ui,
    agent: Id,
    slice: SourceSlice<'_>,
    header: &HistoryPresentation,
    origin: Option<&Presentation>,
) -> Option<&'a ToolExecution> {
    if slice.metadata.source.call.is_some()
        && (reference(slice, header).is_none() || origin.is_none())
    {
        return None;
    }
    let run = header.run?;
    let id = header.call_id.as_deref()?;
    if ui
        .snapshot
        .run_sessions
        .get(&run)
        .is_some_and(|session| *session != slice.metadata.source.session)
    {
        return None;
    }
    let mut matches = ui.snapshot.tools.iter().filter(|tool| {
        tool.agent == agent
            && tool.run == run
            && tool.id == id
            && origin.is_none_or(|call| {
                call.run == run
                    && call.name == tool.name
                    && call.arguments.as_ref() == Some(&tool.arguments)
            })
    });
    let result = matches.next()?;
    (matches.next().is_none() && fits_preview(result)).then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_preview_budget_counts_the_serialized_record() {
        let mut record = ToolExecution {
            tool_session: None,
            tool_generation: 1,
            approval: None,
            id: "call".into(),
            run: 1,
            agent: 1,
            name: "tool".into(),
            arguments: serde_json::Value::Null,
            state: "completed".into(),
            output: Some(serde_json::json!("小")),
            error: None,
            progress: String::new(),
            started_ms: 0,
            finished_ms: Some(1),
        };
        assert!(fits_preview(&record));
        record.output = Some(serde_json::Value::String("界".repeat(4096)));
        assert!(!fits_preview(&record));
    }
}
