//! Agent 管理命令、语法和只读快照投影。
use super::*;
use crate::command_syntax::{
    ArgumentKind as K, ArgumentSpec as A, CommandSyntax, Entity, PathBase,
    Route,
};

/// 执行与补全共享的操作身份。
const OPERATIONS: &[&str] = &[
    "list", "show", "switch", "start", "stop", "restart", "retry", "clear",
    "destroy", "send", "create",
];

/// 内置 /agent 的完整声明，末尾保留普通创建简写。
pub(crate) fn syntax() -> CommandSyntax {
    let create = || {
        vec![
            A::required("名称", K::Text),
            A::required("角色", K::Entity(Entity::Role)).optional(),
            A::required("模型", K::Entity(Entity::Model)).optional(),
            A::required(
                "工作区",
                K::Path {
                    base: PathBase::AgentWorkspace,
                    directories: true,
                    extensions: vec![],
                },
            )
            .optional(),
        ]
    };
    let mut routes = vec![Route::default()];
    for operation in OPERATIONS {
        let mut arguments =
            vec![A::required("操作", K::Literal((*operation).into()))];
        match *operation {
            "list" => {}
            "create" => arguments.extend(create()),
            _ => {
                arguments
                    .push(A::required("agentID", K::Entity(Entity::Agent)));
                if *operation == "show" {
                    arguments.push(
                        A::required(
                            "page",
                            K::Integer {
                                min: 1,
                                max: u64::MAX,
                            },
                        )
                        .optional(),
                    );
                }
                if *operation == "send" {
                    arguments.push(A::required(
                        "正文",
                        K::RawTail { attachments: false },
                    ));
                }
            }
        }
        routes.push(Route {
            arguments,
            ..Default::default()
        });
    }
    routes.push(Route {
        arguments: create(),
        ..Default::default()
    });
    CommandSyntax { routes }
}

/// show 的实体候选同时包含已销毁身份。
pub(crate) fn includes_retired(text: &str) -> bool {
    let tokens = crate::command_syntax::tokenize(text);
    tokens.first().is_some_and(|t| t.value == "/agent")
        && tokens.get(1).is_some_and(|t| t.value == "show")
}

impl Ui {
    /// 销毁后的编辑内容退回启动草稿，下一次创建接管原窗口身份。
    pub(super) fn reconcile_agent_removal(&mut self, focused: Option<Id>) {
        let default_retired = self
            .default_input_window
            .and_then(|id| self.desktop.window(id))
            .and_then(|window| self.desktop.buffer(window.buffer))
            .and_then(|buffer| buffer.content.agent)
            .is_some_and(|id| !self.snapshot.agents.contains_key(&id));
        let retired_buffers =
            self.desktop
                .buffers()
                .filter(|buffer| {
                    buffer.content.agent.is_some_and(|id| {
                        !self.snapshot.agents.contains_key(&id)
                    })
                })
                .map(|buffer| buffer.id)
                .collect::<Vec<_>>();
        for id in retired_buffers {
            let buffer = self.desktop.buffer_mut(id).unwrap();
            buffer.content.error =
                Some("Agent 已销毁，历史与草稿只读保留".into());
        }
        if self.snapshot.agents.is_empty() && self.bootstrap_buffers.is_none() {
            let draft = focused
                .and_then(|id| self.agent_buffers.get(&id))
                .or_else(|| self.agent_buffers.values().next())
                .and_then(|buffers| self.desktop.buffer(buffers.editor))
                .and_then(|buffer| buffer.content.pane.clone());
            let buffers = self.agent_bootstrap();
            if let Some(draft) = draft {
                self.desktop
                    .buffer_mut(buffers.editor)
                    .unwrap()
                    .content
                    .pane = Some(draft);
            }
            for (window, buffer) in [
                (self.default_input_window, buffers.editor),
                (self.default_view_window, buffers.conversation),
            ] {
                if let Some(window) = window
                    && let Err(error) = self.bind_window(window, buffer)
                {
                    self.notify(
                        crate::notifications::Level::Error,
                        error.to_string(),
                    );
                }
            }
        }
        self.agent_slots.retain(|_, buffer| {
            self.desktop.buffer(*buffer).is_some_and(|buffer| {
                buffer
                    .content
                    .agent
                    .is_none_or(|id| self.snapshot.agents.contains_key(&id))
            })
        });
        self.agent_buffers
            .retain(|id, _| self.snapshot.agents.contains_key(id));
        self.window_agents
            .retain(|_, id| self.snapshot.agents.contains_key(id));
        if default_retired
            && !self.snapshot.agents.is_empty()
            && let Err(error) = self.select_agent(0, true)
        {
            self.notify(crate::notifications::Level::Error, error.to_string());
        }
    }

    /// 只读命令直接完成；变更等待运行时 checkpoint 回执。
    pub(crate) fn agent_command(
        &mut self,
        text: &str,
        tokens: &[Token],
    ) -> Result<Option<Command>> {
        let parsed = syntax().parse(text).map_err(Error::InvalidArguments)?;
        let operation = tokens.get(1).map(|t| t.value.as_str());
        if operation.is_none() || operation == Some("list") {
            if tokens.len() > 2 {
                return Err(Error::InvalidArguments("/agent list".into()));
            }
            self.show_agents()?;
            return Ok(None);
        }
        let operation = operation.unwrap();
        if operation == "create" || !OPERATIONS.contains(&operation) {
            let offset = if operation == "create" { 2 } else { 1 };
            return self.create_agent_command(&tokens[offset..]).map(Some);
        }
        // 普通创建分支不能吞掉缺少 ID 的保留操作词。
        if parsed.route == OPERATIONS.len() + 1 {
            return Err(Error::InvalidArguments(format!(
                "/agent {operation} 需要 agentID"
            )));
        }
        let id = Self::parse_id(tokens.get(2).map(|t| t.value.as_str()))?;
        if operation == "show" {
            let page = tokens
                .get(3)
                .map(|token| token.value.parse::<u64>())
                .transpose()
                .map_err(|_| Error::InvalidArguments("page 需要正整数".into()))?
                .unwrap_or(1);
            self.show_agent(id, page)?;
            return Ok(None);
        }
        let retired_destroy = operation == "destroy"
            && self.snapshot.retired_agents.contains_key(&id);
        if !self.snapshot.agents.contains_key(&id) && !retired_destroy {
            return Err(Error::Unknown(format!("agent {id}")));
        }
        if operation == "switch" {
            let index = self
                .snapshot
                .agents
                .keys()
                .position(|key| *key == id)
                .unwrap();
            self.select_agent(index, true)?;
            self.focus_editor()?;
            return Ok(None);
        }
        let command = match operation {
            "start" | "stop" => Command::SetAgentEnabled {
                agent: id,
                enabled: operation == "start",
            },
            "restart" => Command::RestartAgent { agent: id },
            "retry" => Command::RetryAgentWorkspace { agent: id },
            "clear" => Command::ClearSession { agent: id },
            "destroy" => Command::DestroyAgent { agent: id },
            "send" => Command::Send {
                from: self.focused_agent().ok_or_else(missing_agent)?,
                to: id,
                task: None,
                reply_to: None,
                text: parsed
                    .arguments
                    .iter()
                    .find(|arg| arg.id == "正文")
                    .unwrap()
                    .value
                    .clone(),
            },
            _ => unreachable!("已解析的 Agent 操作"),
        };
        self.notify(
            crate::notifications::Level::Info,
            format!("Agent #{id} · {operation} · 等待运行时确认"),
        );
        Ok(Some(command))
    }

    fn create_agent_command(&self, tokens: &[Token]) -> Result<Command> {
        let mut words = tokens.iter().map(|t| t.value.as_str());
        let name = words.next().ok_or_else(|| {
            Error::InvalidArguments(
                "/agent create 名称 [角色] [模型] [工作区]".into(),
            )
        })?;
        let role = words
            .next()
            .map(str::to_owned)
            .or_else(|| self.default_role.clone())
            .or_else(|| self.snapshot.roles.keys().next().cloned())
            .ok_or_else(|| {
                Error::InvalidArguments("缺少角色参数且无可用默认角色".into())
            })?;
        let model = words.next().map(str::to_owned).unwrap_or_default();
        let workspace = words
            .next()
            .map(std::path::PathBuf::from)
            .or_else(|| self.agent().map(|a| a.workspace.clone()))
            .unwrap_or(std::env::current_dir()?);
        Ok(Command::CreateAgent {
            name: name.into(),
            role,
            model,
            workspace,
        })
    }

    fn show_agents(&mut self) -> Result<()> {
        let mut rows =
            vec!["Agent 名称 / ID / 状态 / 当前工作 / 排队数".into()];
        for agent in self.snapshot.agents.values() {
            rows.push(format!(
                "{} / #{} / {} / {:?} / {}",
                agent.name,
                agent.id,
                if self.snapshot.workspace_failures.contains_key(&agent.id) {
                    "工作区不可用"
                } else if self.snapshot.agent_lifecycle.contains_key(&agent.id)
                {
                    "closing · 等待资源排空"
                } else if agent.enabled {
                    "enabled"
                } else {
                    "stopped"
                },
                agent.current,
                agent.queue.len()
            ));
            if let Some(lifecycle) =
                self.snapshot.agent_lifecycle.get(&agent.id)
            {
                rows.push(format!("  lifecycle: {lifecycle:?}"));
            }
        }
        if self.snapshot.agents.is_empty() {
            rows.push("当前没有 Agent，使用 /agent create 名称 创建".into());
        }
        rows.push("详情与历史：/agent show ID".into());
        self.agent_page("AGENTS", rows.join("\n"))
    }

    fn show_agent(&mut self, id: Id, page: u64) -> Result<()> {
        let agent = self
            .snapshot
            .agents
            .get(&id)
            .or_else(|| self.snapshot.retired_agents.get(&id))
            .ok_or_else(|| Error::Unknown(format!("agent {id}")))?;
        let retired = self.snapshot.retired_agents.contains_key(&id);
        let mut text = format!(
            "Agent {} / #{}\nstatus: {}\nrole: {}\nmodel: {}\n\
             workspace: {}\nsession: {}\ncurrent: {:?}\nqueue: {:?}\n\
             lifecycle: {:?}\nerror: {:?}\n\nHistory · session #{}\n",
            agent.name,
            id,
            if retired {
                "destroyed"
            } else if self.snapshot.workspace_failures.contains_key(&id) {
                "工作区不可用"
            } else if self.snapshot.agent_lifecycle.contains_key(&id) {
                "closing · 等待资源排空"
            } else if agent.enabled {
                "enabled"
            } else {
                "stopped"
            },
            agent.role,
            agent.model,
            agent.workspace.display(),
            agent.session,
            agent.current,
            agent.queue,
            self.snapshot
                .agent_lifecycle
                .get(&id)
                .map(|state| state.operation),
            self.snapshot
                .agent_lifecycle
                .get(&id)
                .and_then(|state| state.error.as_ref())
                .or_else(|| self
                    .snapshot
                    .runs
                    .values()
                    .rev()
                    .find(|r| r.agent == id)
                    .and_then(|r| r.error.as_ref())),
            agent.session,
        );
        if let Some(issue) = self.snapshot.workspace_failures.get(&id) {
            text.push_str(&format!(
                "\n{issue}\n修复后运行 /agent retry {id}\n"
            ));
        }
        if let Some(session) = self.snapshot.sessions.get(&agent.session) {
            text.push_str(&format!(
                "\n消息有界预览：最新 8 条 / 共 {} 条，每条最多 512 字符\n",
                session.messages.len()
            ));
            for message in session.messages.iter().rev().take(8) {
                text.push_str(&format!(
                    "\n{}\n{}\n",
                    preview(&message.role),
                    preview(&message.content)
                ));
            }
        }
        let total = self
            .snapshot
            .runs
            .values()
            .filter(|run| run.agent == id)
            .count();
        let offset = usize::try_from(page.saturating_sub(1))
            .unwrap_or(usize::MAX)
            .saturating_mul(10);
        text.push_str(&format!(
            "\nRun 有界预览：第 {page} 页 / 共 {total} 项，每页最多 10 项\n\
             历史下一页：/agent show {id} {}\n",
            page.saturating_add(1)
        ));
        for run in self
            .snapshot
            .runs
            .values()
            .rev()
            .filter(|run| run.agent == id)
            .skip(offset)
            .take(10)
        {
            text.push_str(&format!(
                "\nRun #{} · {:?} · session {:?}\n{}\n",
                run.id,
                run.state,
                self.snapshot.run_sessions.get(&run.id),
                preview(&run.text)
            ));
        }
        self.agent_page("AGENT DETAILS · HISTORY", text)
    }

    fn agent_page(&mut self, title: &str, text: String) -> Result<()> {
        self.help_document(249, title, text)?;
        if let Some(window) = self.desktop.focused() {
            let viewport =
                self.desktop.viewport_mut(window).map_err(|error| {
                    Error::InvalidTransition(format!("窗口操作失败：{error}"))
                })?;
            viewport.follow = false;
            viewport.scroll = 0;
        }
        Ok(())
    }
}

/// 按 Unicode 字符截断，避免大历史在 UI 线程复制整段正文。
fn preview(text: &str) -> String {
    text.chars().take(512).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn ui() -> Ui {
        let mut snapshot = Snapshot::default();
        for id in 1..=2 {
            snapshot.agents.insert(
                id,
                Agent {
                    backend: None,
                    id,
                    name: format!("worker-{id}"),
                    role: "reviewer".into(),
                    model: "local".into(),
                    workspace: ".".into(),
                    session: id + 10,
                    current: None,
                    queue: vec![],
                    revision: 0,
                    enabled: true,
                },
            );
        }
        let mut ui = Ui::new(snapshot);
        ui.default_role = Some("reviewer".into());
        ui
    }

    fn focused_text(ui: &Ui) -> String {
        let window = ui.desktop.focused().unwrap();
        let buffer = ui.desktop.window(window).unwrap().buffer;
        ui.desktop.buffer(buffer).unwrap().content.text()
    }

    proptest! {
        #[test]
        fn raw_send_preserves_body_and_focused_sender(
            tail in "[a-zA-Z0-9 😀]{0,80}", sender in 1u64..=2,
        ) {
            let mut ui = ui();
            ui.command(format!("/agent switch {sender}")).unwrap();
            let body = format!("--literal 'unclosed \\\\ @missing {tail}  ");
            let command = ui.command(format!("/agent send 2 {body}")).unwrap();
            match command.unwrap() {
                Command::Send { from, to, task, reply_to, text } => {
                    prop_assert_eq!(from, sender);
                    prop_assert_eq!(to, 2);
                    prop_assert_eq!(task, None);
                    prop_assert_eq!(reply_to, None);
                    prop_assert_eq!(text, body);
                }
                command => prop_assert!(false, "{command:?}"),
            }
        }

        #[test]
        fn declarations_cover_routes_and_missing_ids(index in 1usize..9) {
            let operation = OPERATIONS[index];
            let mut ui = ui();
            let incomplete = format!("/agent {operation}");
            prop_assert!(matches!(ui.command(incomplete),
                Err(Error::InvalidArguments(_))));
            let unknown = format!("/agent {operation} 999999 body");
            let unknown = if operation == "send" { unknown } else {
                format!("/agent {operation} 999999")
            };
            prop_assert!(matches!(ui.command(unknown), Err(Error::Unknown(_))));
            let prefix = "/agent ";
            let context = syntax().locate(prefix, prefix.len()).unwrap();
            prop_assert!(context.kinds.contains(&K::Literal(operation.into())));
        }

        #[test]
        fn switch_synchronizes_targets_and_preserves_drafts(
            first in "[a-z]{1,30}", second in "[A-Z]{1,30}",
        ) {
            let mut ui = ui();
            ui.command("/agent switch 1".into()).unwrap();
            ui.pane().editor.text = first.clone();
            ui.command("/agent switch 2".into()).unwrap();
            ui.pane().editor.text = second.clone();
            ui.command("/agent switch 1".into()).unwrap();
            prop_assert_eq!(&ui.pane().editor.text, &first);
            prop_assert_eq!(ui.focused_agent(), Some(1));
            for window in [ui.default_input_window, ui.default_view_window] {
                let window = ui.desktop.window(window.unwrap()).unwrap();
                let buffer = ui.desktop.buffer(window.buffer).unwrap();
                prop_assert_eq!(buffer.content.agent, Some(1));
            }
            ui.command("/agent switch 2".into()).unwrap();
            prop_assert_eq!(&ui.pane().editor.text, &second);
        }

        #[test]
        fn creation_shorthand_keeps_defaults(name in "worker[a-z]{1,20}") {
            let mut ui = ui();
            for command in [format!("/agent {name}"),
                format!("/agent create {name}")]
            {
                match ui.command(command).unwrap().unwrap() {
                    Command::CreateAgent { name: actual, role, model, .. } => {
                        prop_assert_eq!(actual.as_str(), name.as_str());
                        prop_assert_eq!(role, "reviewer");
                        prop_assert_eq!(model, "");
                    }
                    command => prop_assert!(false, "{command:?}"),
                }
            }
        }
    }

    #[test]
    fn queries_return_locally_and_retired_identity_is_read_only() {
        let mut ui = ui();
        assert!(ui.command("/agent".into()).unwrap().is_none());
        assert!(focused_text(&ui).contains("worker-1 / #1"));
        let mut snapshot = ui.snapshot.clone();
        let agent = snapshot.agents.remove(&2).unwrap();
        snapshot.retired_agents.insert(2, agent);
        ui.update(snapshot);
        assert!(ui.command("/agent show 2".into()).unwrap().is_none());
        assert!(focused_text(&ui).contains("status: destroyed"));
        assert!(includes_retired("/agent show 2"));
        assert!(!includes_retired("/agent switch 2"));
        assert!(matches!(
            ui.command("/agent switch 2".into()),
            Err(Error::Unknown(_))
        ));
    }

    #[test]
    fn removing_last_agent_keeps_editable_bootstrap_and_history() {
        let mut ui = ui();
        ui.command("/agent switch 1".into()).unwrap();
        ui.pane().editor.text = "draft retained".into();
        let mut snapshot = ui.snapshot.clone();
        snapshot.retired_agents = std::mem::take(&mut snapshot.agents);
        ui.update(snapshot);
        assert_eq!(ui.pane().editor.text, "draft retained");
        assert!(ui.bootstrap_buffers.is_some());
        assert!(matches!(
            ui.command("/agent create replacement".into()).unwrap(),
            Some(Command::CreateAgent { .. })
        ));
        assert!(ui.command("/agent show 1".into()).unwrap().is_none());
        assert!(focused_text(&ui).contains("History"));
    }

    #[test]
    fn retired_split_in_other_tab_keeps_draft_with_live_send_target() {
        let mut ui = ui();
        ui.command("/agent switch 1".into()).unwrap();
        ui.pane().editor.text = "retired draft 😀".into();
        let original = ui
            .desktop
            .window(ui.desktop.focused().unwrap())
            .unwrap()
            .buffer;
        let split = ui
            .split_focused(crate::framework::Axis::Horizontal)
            .unwrap();
        ui.new_tab().unwrap();
        ui.command("/agent switch 2".into()).unwrap();
        let mut snapshot = ui.snapshot.clone();
        let retired = snapshot.agents.remove(&1).unwrap();
        snapshot.retired_agents.insert(1, retired);
        ui.update(snapshot);
        ui.focus_window(split).unwrap();
        assert_eq!(ui.desktop.window(split).unwrap().buffer, original);
        assert_eq!(ui.desktop.buffer(original).unwrap().content.agent, Some(1));
        assert_eq!(
            ui.desktop.buffer(original).unwrap().content.text(),
            "retired draft 😀"
        );
        assert!(!ui.focused_editable());
        assert_eq!(ui.focused_agent(), Some(2));
        assert!(ui.window_agents.values().all(|id| *id != 1));
        assert!(matches!(
            ui.command("/agent send 2 hello".into()).unwrap(),
            Some(Command::Send { from: 2, .. })
        ));
        assert!(ui.agent_slots.values().all(|buffer| {
            ui.desktop.buffer(*buffer).unwrap().content.agent != Some(1)
        }));
    }

    #[test]
    fn last_removal_preserves_history_identity_across_bootstrap_adoption() {
        let mut ui = ui();
        ui.command("/agent switch 1".into()).unwrap();
        ui.split_focused(crate::framework::Axis::Horizontal)
            .unwrap();
        let editor = ui
            .desktop
            .window(ui.desktop.focused().unwrap())
            .unwrap()
            .buffer;
        let mut snapshot = ui.snapshot.clone();
        let replacement = snapshot.agents[&2].clone();
        snapshot.retired_agents = std::mem::take(&mut snapshot.agents);
        ui.update(snapshot);
        assert_eq!(ui.desktop.buffer(editor).unwrap().content.agent, Some(1));
        assert_ne!(ui.bootstrap_buffers.unwrap().editor, editor);
        let mut snapshot = ui.snapshot.clone();
        snapshot.agents.insert(
            3,
            Agent {
                id: 3,
                ..replacement
            },
        );
        ui.update(snapshot);
        assert_eq!(ui.desktop.buffer(editor).unwrap().content.agent, Some(1));
        assert_eq!(ui.focused_agent(), Some(3));
    }

    #[test]
    fn run_history_pages_copy_only_bounded_results() {
        let mut ui = ui();
        for id in 1..=25 {
            ui.snapshot.runs.insert(
                id,
                Run {
                    id,
                    agent: 1,
                    task: id,
                    subject: ExecutionSubject::ConversationTurn(id),
                    lease: 0,
                    state: RunState::Completed,
                    prompt: "PROMPT_MUST_STAY_OUT_OF_PREVIEW".repeat(1000),
                    tools: vec![],
                    text: format!("result-{id}:{}", "😀界".repeat(1000)),
                    error: None,
                    steps: 1,
                    input_tokens: 0,
                    output_tokens: 0,
                    requests: vec![],
                },
            );
        }
        ui.command("/agent show 1 2".into()).unwrap();
        let text = focused_text(&ui);
        assert!(text.contains("共 25 项"));
        assert!(text.contains("Run #15 ·"));
        assert!(text.contains("Run #6 ·"));
        assert!(!text.contains("Run #16 ·"));
        assert!(!text.contains("Run #5 ·"));
        assert!(!text.contains("PROMPT_MUST_STAY_OUT_OF_PREVIEW"));
        assert_eq!(text.matches("\nRun #").count(), 10);
        assert!(text.chars().count() < 6500);
    }

    #[test]
    fn huge_unicode_history_has_bounded_message_preview() {
        let mut ui = ui();
        let messages = (0..1000)
            .map(|index| {
                Message::text(
                    "assistant",
                    format!("message-{index}:{}", "😀界".repeat(5000)),
                )
            })
            .collect();
        ui.snapshot.sessions.insert(
            11,
            Session {
                recovery: Default::default(),
                id: 11,
                messages,
                summaries: vec![],
                context_tokens: 0,
                context_revision: 0,
            },
        );
        ui.command("/agent show 1".into()).unwrap();
        let text = focused_text(&ui);
        assert!(text.contains("共 1000 条"));
        assert!(text.contains("message-999:"));
        assert!(!text.contains("message-991:"));
        assert!(text.chars().count() < 5000);
        assert_eq!(preview(&"😀界".repeat(1000)).chars().count(), 512);
        let parsed = syntax().parse("/agent show 1 2").unwrap();
        assert!(
            parsed
                .arguments
                .iter()
                .any(|arg| { arg.id == "page" && arg.value == "2" })
        );
    }
}
