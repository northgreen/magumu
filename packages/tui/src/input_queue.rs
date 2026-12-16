//! 输入查询与 Actor 确认后的恢复；始终定位输入所属 Agent 的 Buffer。
use crate::Ui;
pub(crate) use magumu_session_api::components::withdrawn_draft::WithdrawnDraft;
use magumu_session_api::{Error, Id, Result, Snapshot};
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

pub(crate) fn restore_checked(
    ui: &mut Ui,
    withdrawn: WithdrawnDraft,
    targets: &std::collections::BTreeMap<Id, crate::framework::BufferId>,
) -> Result<()> {
    let WithdrawnDraft {
        agent,
        text,
        images,
    } = withdrawn;
    let buffer = ui
        .agent_buffers
        .get(&agent)
        .ok_or_else(|| Error::InvalidTransition("原输入 Buffer 已关闭".into()))?
        .editor;
    // BufferId is allocated monotonically; a replacement gets a fresh identity.
    if targets.get(&agent) != Some(&buffer) {
        return Err(Error::InvalidTransition("原输入 Buffer 已更换".into()));
    }
    let pane = ui
        .desktop
        .buffer_mut(buffer)
        .and_then(|buffer| buffer.content.pane.as_mut())
        .ok_or_else(|| {
            Error::InvalidTransition("原输入 Buffer 已失效".into())
        })?;
    let mut draft = text;
    if !pane.editor.text.is_empty() {
        draft.push('\n');
        draft.push_str(&pane.editor.text);
    }
    pane.attachments.extend(images);
    ui.replace_editor_text(buffer, draft)?;
    Ok(())
}
