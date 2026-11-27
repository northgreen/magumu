//! 连续业务增量的事务式预检与局部失效，终态始终由权威快照同步。
use crate::Ui;
use next_agent::{Error, Event, EventKind, Result};
use std::collections::BTreeSet;

/// 事件只携带调用 ID；跨 Run 复用时要求唯一在途 owner，否则回读快照。
fn progress_target(ui: &Ui, call: &str) -> Option<usize> {
    let mut targets = ui.snapshot.tools.iter().enumerate().filter(|(_, tool)| {
        tool.id == call && tool.finished_ms.is_none() && tool.state == "running"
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
            EventKind::TextDelta { run, .. } => ui.snapshot.runs.contains_key(run),
            EventKind::ToolProgress { call, .. } => progress_target(ui, call).is_some(),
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
                let run = ui.snapshot.runs.get_mut(&run).unwrap();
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

fn invalidate(ui: &mut Ui, affected: &BTreeSet<next_agent::Id>) {
    let previous = ui.content_generation;
    ui.content_generation = previous.wrapping_add(1);
    for (buffer, (generation, _, _)) in &mut ui.projection_cache {
        if let Some(buffer) = ui.desktop.buffer(*buffer)
            && *generation == previous
            && buffer.content.kind != crate::BufferKind::Header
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
    use crate::{Bindings, Ui};
    use next_agent::{Event, EventKind, Snapshot, ToolExecution};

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
        let bindings = Bindings::default();
        let result = dispatch(
            &mut ui,
            &bindings,
            InputAction::TextDeltas(vec![progress(1, "first"), progress(3, "gap")]),
        );
        assert!(result.is_err());
        assert_eq!(ui.snapshot.sequence, 0);
        assert!(ui.snapshot.tools[0].progress.is_empty());
        dispatch(
            &mut ui,
            &bindings,
            InputAction::TextDeltas(vec![progress(1, "first"), progress(2, " last")]),
        )
        .unwrap();
        assert_eq!(ui.snapshot.sequence, 2);
        assert_eq!(ui.snapshot.tools[0].progress, "first last");
        dispatch(
            &mut ui,
            &bindings,
            InputAction::TextDeltas(vec![progress(3, &"x".repeat(20_000))]),
        )
        .unwrap();
        assert_eq!(ui.snapshot.tools[0].progress.len(), 8192);
        let generation = ui.content_generation;
        dispatch(
            &mut ui,
            &bindings,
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
                    &Bindings::default(),
                    InputAction::TextDeltas(vec![progress(1, "stale")]),
                )
                .is_err()
            );
            assert_eq!(ui.snapshot.sequence, 0);
            assert!(ui.snapshot.tools[0].progress.is_empty());
        }
    }
}
