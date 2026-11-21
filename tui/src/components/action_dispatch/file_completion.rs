//! 文件补全固定原编辑视图；等待期间不借用Ui，迟到结果不能改写新草稿。
use composition_compat::GuestContext;
use next_agent::{Application, Error, Result};
use std::{cell::RefCell, path::PathBuf, rc::Rc};

struct CompletionPlan {
    text: String,
    cursor: usize,
    prefix: String,
    workspace: PathBuf,
    window: Option<crate::framework::WindowId>,
    buffer: Option<(crate::framework::BufferId, u64)>,
}
impl CompletionPlan {
    fn capture(ui: &mut crate::Ui) -> Option<Self> {
        let editor = &ui.pane().editor;
        let text = editor.text.clone();
        let cursor = editor.cursor;
        let prefix = text
            .split_whitespace()
            .last()?
            .strip_prefix('@')?
            .to_owned();
        let window = ui.desktop.focused();
        let buffer = window
            .and_then(|id| ui.desktop.window(id))
            .and_then(|view| ui.desktop.buffer(view.buffer))
            .map(|buffer| (buffer.id, buffer.revision));
        Some(Self {
            text,
            cursor,
            prefix,
            workspace: ui.agent()?.workspace.clone(),
            window,
            buffer,
        })
    }

    fn commit(self, ui: &mut crate::Ui, value: String) -> Result<()> {
        let current = Self::capture(ui);
        if !current.is_some_and(|current| {
            current.window == self.window
                && current.buffer == self.buffer
                && current.workspace == self.workspace
                && current.text == self.text
                && current.cursor == self.cursor
        }) {
            return Err(Error::InvalidTransition("补全目标已改变".into()));
        }
        let before = ui.edit_before();
        let cut = self.text.len() - self.prefix.len();
        let editor = &mut ui.pane().editor;
        editor.text = format!("{}{}", &self.text[..cut], value);
        editor.cursor = editor.text.len();
        ui.edit_after(before);
        Ok(())
    }
}

pub(super) async fn complete(
    app: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<crate::Ui>>,
) -> Result<()> {
    let Some(plan) = CompletionPlan::capture(&mut state.borrow_mut()) else {
        return Ok(());
    };
    let scope = app
        .scope_in(
            root,
            "ui.file_completion",
            vec![next_agent::components::workspace::INTERFACE.into()],
        )
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?;
    let result = async {
        let workspace = scope
            .require(next_agent::components::workspace::INTERFACE)
            .await?;
        let client = next_agent::components::workspace::WorkspaceServiceClient::new(
            workspace,
            scope.context(),
        )?;
        client
            .complete(plan.workspace.clone().into(), plan.prefix.clone())
            .await
    }
    .await;
    let cleanup = scope.close().await;
    let output = result.map_err(|error| Error::Protocol(error.to_string()))?;
    cleanup.map_err(|error| Error::Protocol(error.to_string()))?;
    if let Some(value) = output? {
        plan.commit(&mut state.borrow_mut(), value)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ui() -> crate::Ui {
        let mut snapshot = next_agent::Snapshot::default();
        snapshot.agents.insert(
            1,
            next_agent::Agent {
                id: 1,
                name: "completion".into(),
                role: "reviewer".into(),
                model: "demo".into(),
                workspace: ".".into(),
                session: 1,
                current: None,
                queue: vec![],
                revision: 0,
                enabled: true,
            },
        );
        let mut ui = crate::Ui::new(snapshot);
        ui.pane().editor.insert("查看 @src");
        ui
    }

    #[test]
    fn completion_commits_only_to_the_captured_editor() {
        let mut ui = ui();
        let plan = CompletionPlan::capture(&mut ui).unwrap();
        plan.commit(&mut ui, "src/main.rs".into()).unwrap();
        assert_eq!(ui.pane().editor.text, "查看 @src/main.rs");
    }

    #[test]
    fn unchanged_text_does_not_bypass_buffer_revision_or_cursor_validation() {
        let mut ui = ui();
        let plan = CompletionPlan::capture(&mut ui).unwrap();
        let buffer = plan.buffer.unwrap().0;
        ui.desktop.buffer_mut(buffer).unwrap().revision += 1;
        assert!(matches!(plan.commit(&mut ui, "other".into()),
            Err(Error::InvalidTransition(message)) if message == "补全目标已改变"));
        assert_eq!(ui.pane().editor.text, "查看 @src");

        let plan = CompletionPlan::capture(&mut ui).unwrap();
        ui.pane().editor.left();
        assert!(matches!(plan.commit(&mut ui, "other".into()),
            Err(Error::InvalidTransition(message)) if message == "补全目标已改变"));
        assert_eq!(ui.pane().editor.text, "查看 @src");
    }
}
