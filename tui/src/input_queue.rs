//! 输入查询与 Actor 确认后的恢复；始终定位输入所属 Agent 的 Buffer。
use crate::Ui;
use magumu_orchestration::{
    ContentBlock, Error, Id, Result, Snapshot, TaskState,
};
#[cfg(test)]
#[path = "input_queue_tests.rs"]
mod tests;

pub(crate) fn describe(
    snapshot: &Snapshot,
    agent: Id,
    id: Option<Id>,
) -> String {
    let mut rows = vec!["输入队列 · 稳定 ID / 状态 / 附件数 / 正文".into()];
    for item in snapshot
        .interjections
        .iter()
        .filter(|item| item.agent == agent && id.is_none_or(|id| id == item.id))
    {
        let state = if item.withdrawn {
            "已撤回"
        } else if item.delivered {
            "已交付或转入普通轮次"
        } else {
            "待发插话"
        };
        rows.push(format!(
            "#{} / {state} / {}\n{}",
            item.id,
            item.blocks.len(),
            item.text
        ));
    }
    for turn in snapshot.turns.values().filter(|turn| {
        turn.execution.assigned == Some(agent)
            && id.is_none_or(|id| id == turn.execution.id)
    }) {
        let input = &turn.execution;
        rows.push(format!(
            "#{} / {:?} / {}\n{}",
            input.id,
            input.state,
            input.blocks.len(),
            input.title
        ));
    }
    rows.join("\n\n")
}

#[cfg(test)]
pub(crate) fn restore(ui: &mut Ui, snapshot: &Snapshot, id: Id) -> Result<()> {
    restore_inner(ui, snapshot, id, None)
}

pub(crate) fn restore_checked(
    ui: &mut Ui,
    snapshot: &Snapshot,
    id: Id,
    targets: &std::collections::BTreeMap<Id, crate::framework::BufferId>,
) -> Result<()> {
    restore_inner(ui, snapshot, id, Some(targets))
}

fn restore_inner(
    ui: &mut Ui,
    snapshot: &Snapshot,
    id: Id,
    targets: Option<
        &std::collections::BTreeMap<Id, crate::framework::BufferId>,
    >,
) -> Result<()> {
    let (agent, text, blocks) = if let Some(item) = snapshot
        .interjections
        .iter()
        .find(|item| item.id == id && item.withdrawn)
    {
        (item.agent, &item.text, &item.blocks)
    } else {
        let input = &snapshot
            .turns
            .get(&id)
            .filter(|turn| turn.execution.state == TaskState::Cancelled)
            .ok_or_else(|| Error::InvalidTransition("撤回记录已失效".into()))?
            .execution;
        (
            input.assigned.ok_or(Error::Cancelled)?,
            &input.title,
            &input.blocks,
        )
    };
    let buffer = ui
        .agent_buffers
        .get(&agent)
        .ok_or_else(|| Error::InvalidTransition("原输入 Buffer 已关闭".into()))?
        .editor;
    // BufferId is allocated monotonically; a replacement gets a fresh identity.
    if targets.is_some_and(|targets| targets.get(&agent) != Some(&buffer)) {
        return Err(Error::InvalidTransition("原输入 Buffer 已更换".into()));
    }
    let pane = ui
        .desktop
        .buffer_mut(buffer)
        .and_then(|buffer| buffer.content.pane.as_mut())
        .ok_or_else(|| {
            Error::InvalidTransition("原输入 Buffer 已失效".into())
        })?;
    let mut draft = text.clone();
    if !pane.editor.text.is_empty() {
        draft.push('\n');
        draft.push_str(&pane.editor.text);
    }
    pane.attachments
        .extend(blocks.iter().filter_map(|block| match block {
            ContentBlock::Image { image } => Some(image.clone()),
            _ => None,
        }));
    ui.replace_editor_text(buffer, draft)?;
    Ok(())
}
