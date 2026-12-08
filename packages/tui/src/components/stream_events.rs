//! 连续业务增量的事务式预检与局部失效，终态始终由权威快照同步。
use crate::Ui;
use magumu_session_api::{Error, Event, EventKind, Result};
use std::collections::BTreeSet;

/// 缓存只携带当前帧可能显示的进度前缀；保留每个序号供事务预检。
/// 业务结果与取消/终态事件完全不经过此缓存。
pub(crate) fn buffer(events: &mut Vec<Event>, mut event: Event) -> bool {
    if let EventKind::ToolProgress { call, text } = &mut event.kind {
        let captured = events
            .iter()
            .filter_map(|event| match &event.kind {
                EventKind::ToolProgress {
                    call: previous,
                    text,
                } if previous == call => Some(text.len()),
                _ => None,
            })
            .sum::<usize>();
        *text = text
            .chars()
            .take(8192_usize.saturating_sub(captured))
            .collect();
    }
    let bytes = events.iter().map(event_bytes).sum::<usize>();
    if events.len() >= 4096
        || bytes.saturating_add(event_bytes(&event)) > 8 * 1024 * 1024
    {
        return false;
    }
    events.push(event);
    true
}
fn event_bytes(event: &Event) -> usize {
    std::mem::size_of::<Event>()
        + match &event.kind {
            EventKind::TextDelta { text, .. } => text.capacity(),
            EventKind::ToolProgress { call, text } => {
                call.capacity() + text.capacity()
            }
            _ => 0,
        }
}

/// 事件只携带调用 ID；跨 Run 复用时要求唯一在途 owner，否则回读快照。
fn progress_target(ui: &Ui, call: &str) -> Option<usize> {
    let mut targets =
        ui.snapshot.tools.iter().enumerate().filter(|(_, tool)| {
            tool.id == call
                && tool.finished_ms.is_none()
                && tool.state == "running"
        });
    let (index, _) = targets.next()?;
    targets.next().is_none().then_some(index)
}

pub(super) fn apply(ui: &mut Ui, events: Vec<Event>) -> Result<()> {
    let mut sequence = ui.snapshot.sequence;
    // 完整预检后才写入。结构、终态或歧义均回退权威同步，拒绝半批提交。
    for event in &events {
        if event.sequence <= sequence {
            continue;
        }
        let valid = match &event.kind {
            EventKind::TextDelta { run, .. } => {
                ui.snapshot.runs.contains_key(run)
            }
            EventKind::ToolProgress { call, .. } => {
                progress_target(ui, call).is_some()
            }
            _ => false,
        };
        if event.sequence != sequence.saturating_add(1) || !valid {
            return Err(Error::Conflict {
                expected: sequence.saturating_add(1),
                actual: event.sequence,
            });
        }
        sequence = event.sequence;
    }
    let mut affected = BTreeSet::new();
    for event in events {
        if event.sequence <= ui.snapshot.sequence {
            continue;
        }
        match event.kind {
            EventKind::TextDelta { run, text } => {
                let Some(agent) =
                    ui.snapshot.runs.get(&run).map(|run| run.agent)
                else {
                    continue;
                };
                if !text.is_empty() {
                    ui.notify_stream_message(agent, run);
                }
                let Some(run) = ui.snapshot.runs.get_mut(&run) else {
                    continue;
                };
                if !text.is_empty() {
                    run.text.push_str(&text);
                    affected.insert(run.agent);
                }
            }
            EventKind::ToolProgress { call, text } => {
                let index = progress_target(ui, &call).unwrap();
                let tool = &mut ui.snapshot.tools[index];
                let remaining = 8192_usize.saturating_sub(tool.progress.len());
                if remaining > 0 && !text.is_empty() {
                    tool.progress.extend(text.chars().take(remaining));
                    affected.insert(tool.agent);
                }
            }
            _ => unreachable!("prevalidated incremental event"),
        }
        ui.snapshot.sequence = event.sequence;
    }
    if affected.is_empty() {
        return Ok(());
    }
    invalidate(ui, &affected);
    Ok(())
}

fn invalidate(ui: &mut Ui, affected: &BTreeSet<magumu_session_api::Id>) {
    let previous = ui.content_generation;
    ui.content_generation = previous.wrapping_add(1);
    for (buffer, (generation, _, _)) in &mut ui.projection_cache {
        if let Some(buffer) = ui.desktop.buffer(*buffer)
            && *generation == previous
            // Agents stamp属于目录语义代次，不能随正文全局代次推进。
            && !matches!(
                buffer.content.kind,
                crate::BufferKind::Header | crate::BufferKind::Agents
            )
            && !(matches!(
                buffer.content.kind,
                crate::BufferKind::Conversation | crate::BufferKind::Tools
            ) && buffer
                .content
                .agent
                .is_some_and(|agent| affected.contains(&agent)))
        {
            *generation = ui.content_generation;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::desktop::{InputAction, dispatch};
    use crate::Ui;
    use magumu_session_api::{Event, EventKind, Snapshot, ToolExecution};

    #[test]
    fn progress_frame_keeps_preview_and_every_sequence_with_bounded_payload() {
        let mut events = Vec::new();
        for sequence in 1..=100 {
            assert!(super::buffer(
                &mut events,
                progress(sequence, &"x".repeat(20_000))
            ));
        }
        assert_eq!(events.len(), 100);
        assert_eq!(events.last().unwrap().sequence, 100);
        let bytes = events
            .iter()
            .map(|event| match &event.kind {
                EventKind::ToolProgress { text, .. } => text.len(),
                _ => 0,
            })
            .sum::<usize>();
        assert_eq!(bytes, 8192);
        assert!(!super::buffer(
            &mut events,
            Event {
                sequence: 101,
                kind: EventKind::TextDelta {
                    run: 1,
                    text: "x".repeat(8 * 1024 * 1024)
                },
            }
        ));
        assert_eq!(events.last().unwrap().sequence, 100);
    }

    fn tool(run: u64) -> ToolExecution {
        ToolExecution {
            tool_session: Some("current-host".into()),
            tool_generation: 7,
            approval: None,
            id: "call".into(),
            run,
            agent: 1,
            name: "process.exec".into(),
            arguments: serde_json::json!({}),
            state: "running".into(),
            output: None,
            error: None,
            progress: String::new(),
            started_ms: 0,
            finished_ms: None,
        }
    }

    fn progress(sequence: u64, text: &str) -> Event {
        Event {
            sequence,
            kind: EventKind::ToolProgress {
                call: "call".into(),
                text: text.into(),
            },
        }
    }

    #[test]
    fn progress_is_local_bounded_and_rejects_gaps_atomically() {
        let mut snapshot = Snapshot::default();
        snapshot.tools.push(tool(10));
        let mut ui = Ui::new(snapshot);
        let result = dispatch(
            &mut ui,
            InputAction::TextDeltas(vec![
                progress(1, "first"),
                progress(3, "gap"),
            ]),
        );
        assert!(result.is_err());
        assert_eq!(ui.snapshot.sequence, 0);
        assert!(ui.snapshot.tools[0].progress.is_empty());
        dispatch(
            &mut ui,
            InputAction::TextDeltas(vec![
                progress(1, "first"),
                progress(2, " last"),
            ]),
        )
        .unwrap();
        assert_eq!(ui.snapshot.sequence, 2);
        assert_eq!(ui.snapshot.tools[0].progress, "first last");
        dispatch(
            &mut ui,
            InputAction::TextDeltas(vec![progress(3, &"x".repeat(20_000))]),
        )
        .unwrap();
        assert_eq!(ui.snapshot.tools[0].progress.len(), 8192);
        let generation = ui.content_generation;
        dispatch(
            &mut ui,
            InputAction::TextDeltas(vec![progress(4, "after cap")]),
        )
        .unwrap();
        assert_eq!(ui.snapshot.sequence, 4);
        assert_eq!(ui.content_generation, generation);
    }

    #[test]
    fn reused_call_ids_and_finished_tools_force_authoritative_refresh() {
        for ambiguous in [false, true] {
            let mut snapshot = Snapshot::default();
            snapshot.tools.push(tool(10));
            if ambiguous {
                snapshot.tools.push(tool(11));
            } else {
                snapshot.tools[0].finished_ms = Some(1);
            }
            let mut ui = Ui::new(snapshot);
            assert!(
                dispatch(
                    &mut ui,
                    InputAction::TextDeltas(vec![progress(1, "stale")]),
                )
                .is_err()
            );
            assert_eq!(ui.snapshot.sequence, 0);
            assert!(ui.snapshot.tools[0].progress.is_empty());
        }
    }
}
