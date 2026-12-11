//! 启动草稿持有未绑定内容，首次权威Agent接管原内容身份。
use super::*;

impl Ui {
    pub(super) fn create_bootstrap_buffers(&mut self) -> AgentBuffers {
        let mut create = |kind, title| {
            self.desktop.create_buffer(
                self.translation.label(title),
                AppBuffer::view(kind, None),
            )
        };
        let buffers = AgentBuffers {
            conversation: create(
                BufferKind::Conversation,
                "conversation-title",
            ),
            editor: create(BufferKind::Editor, "input-title"),
            mail: create(BufferKind::Mail, "mail-title"),
            candidates: create(BufferKind::Candidates, "candidates-title"),
        };
        self.desktop
            .buffer_mut(buffers.editor)
            .unwrap()
            .content
            .pane
            .as_mut()
            .unwrap()
            .completion
            .catalogue = self.commands.clone();
        self.bootstrap_buffers = Some(buffers);
        buffers
    }

    pub(crate) fn bind_bootstrap_buffers(&mut self) {
        let Some(agent) = self
            .snapshot
            .agents
            .keys()
            .nth(self.selected_agent)
            .or_else(|| self.snapshot.agents.keys().next())
            .copied()
        else {
            return;
        };
        let Some(buffers) = self.bootstrap_buffers.take() else {
            return;
        };
        let ids = [
            buffers.conversation,
            buffers.mail,
            buffers.editor,
            buffers.candidates,
        ];
        for id in ids {
            if let Some(buffer) = self.desktop.buffer_mut(id) {
                buffer.content.agent = Some(agent);
                buffer.revision = buffer.revision.wrapping_add(1);
            }
        }
        // 内容身份原地接管，后台引用及模态焦点沿用原框架状态。
        let windows = self
            .desktop
            .windows()
            .filter(|window| {
                ids.contains(&window.buffer)
                    || window.buffer_tabs.as_ref().is_some_and(|tabs| {
                        tabs.iter().any(|id| ids.contains(id))
                    })
            })
            .map(|window| window.id)
            .collect::<Vec<_>>();
        for window in windows {
            self.window_agents.insert(window, agent);
        }
        self.agent_buffers.insert(agent, buffers);
        self.refresh_localized_titles();
    }

    pub(super) fn current_agent_buffers(&mut self) -> Option<AgentBuffers> {
        if let Some(agent) = self
            .focused_agent()
            .filter(|agent| self.snapshot.agents.contains_key(agent))
        {
            self.ensure_agent_buffers(agent);
            return self.agent_buffers.get(&agent).copied();
        }
        self.bootstrap_buffers
    }
}
