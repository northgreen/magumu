use crate::editor::Editor;
use next_agent::*;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Agents,
    Tasks,
    Inbox,
    Components,
}
#[derive(Default)]
pub struct Pane {
    // 编辑器是当前焦点窗口的操作缓存；持久视口/光标位于 Window.viewport
    pub editor: Editor,
    pub unread: usize,
    pub(crate) completion: crate::commands::Completion,
}
pub struct Ui {
    pub(crate) paragraphs: BTreeMap<crate::framework::WindowId, crate::render::ParagraphCache>,
    pub(crate) commands_dirty: bool,
    pub(crate) content_generation: u64,
    pub(crate) projection_cache:
        BTreeMap<crate::framework::BufferId, (u64, composition_core::BindingId, String)>,
    pub(crate) wrap_cache:
        std::cell::RefCell<BTreeMap<crate::framework::BufferId, (u64, u16, usize, usize)>>,
    pub(crate) completion_owner: Option<composition_core::BindingId>,
    pub(crate) commands: Vec<crate::commands::SlashCommand>,
    pub snapshot: Snapshot,
    pub selected_agent: usize,
    pub selected_task: usize,
    pub selected_interaction: usize,
    pub view: View,
    pub desktop: crate::framework::Desktop<crate::workspace::AppBuffer>,
    pub(crate) agent_buffers: BTreeMap<Id, crate::workspace::AgentBuffers>,
    pub(crate) shared_buffers: BTreeMap<u8, crate::framework::BufferId>,
    pub(crate) defaults: Vec<crate::workspace::Defaults>,
    pub(crate) candidate_window: Option<crate::framework::WindowId>,
    pub(crate) window_prefix: bool,
    pub(crate) last_area: ratatui::layout::Rect,
    pub(crate) saved_views: BTreeMap<
        (crate::framework::WindowId, crate::framework::BufferId),
        crate::framework::Viewport,
    >,
    pub(crate) completion_views: BTreeMap<
        (crate::framework::WindowId, crate::framework::BufferId),
        crate::commands::Completion,
    >,
    pub message: String,
    pub quitting: bool,
    pub auto_assign: bool,
}
impl Ui {
    pub fn new(snapshot: Snapshot) -> Self {
        let mut ui = Self::empty(snapshot);
        ui.commands = crate::commands::builtins();
        ui.initialize_workspace();
        ui
    }
    pub(crate) fn empty(snapshot: Snapshot) -> Self {
        Self {
            paragraphs: BTreeMap::new(),
            commands_dirty: true,
            content_generation: 0,
            projection_cache: BTreeMap::new(),
            wrap_cache: Default::default(),
            completion_owner: None,
            commands: vec![],
            snapshot,
            selected_agent: 0,
            selected_task: 0,
            selected_interaction: 0,
            view: View::Agents,
            desktop: Default::default(),
            agent_buffers: BTreeMap::new(),
            shared_buffers: BTreeMap::new(),
            defaults: vec![],
            candidate_window: None,
            window_prefix: false,
            last_area: Default::default(),
            saved_views: BTreeMap::new(),
            completion_views: BTreeMap::new(),
            message:
                "/help for commands · Alt+1 Agents · Alt+2 Tasks · Alt+3 Inbox · Alt+4 Runtime"
                    .into(),
            quitting: false,
            auto_assign: false,
        }
    }
    pub(crate) fn set_commands(&mut self, commands: Vec<crate::commands::SlashCommand>) {
        if self.commands == commands {
            return;
        }
        self.commands = commands;
        let ids = self
            .desktop
            .buffers()
            .filter(|buffer| buffer.content.pane.is_some())
            .map(|buffer| buffer.id)
            .collect::<Vec<_>>();
        for id in ids {
            self.desktop
                .buffer_mut(id)
                .unwrap()
                .content
                .pane
                .as_mut()
                .unwrap()
                .completion
                .catalogue = self.commands.clone();
        }
    }
    pub fn agent(&self) -> Option<&Agent> {
        self.focused_agent()
            .and_then(|id| self.snapshot.agents.get(&id))
    }
    pub fn task(&self) -> Option<&Task> {
        self.snapshot.tasks.values().nth(self.selected_task)
    }
    pub fn interaction(&self) -> Option<&Interaction> {
        self.snapshot
            .interactions
            .values()
            .filter(|i| !i.expired && i.answer.is_none())
            .nth(self.selected_interaction)
    }
    pub fn update(&mut self, snapshot: Snapshot) {
        self.content_generation = self.content_generation.wrapping_add(1);
        let focused = self.agent().map(|a| a.id);
        for (id, run) in &snapshot.runs {
            if run.state == RunState::Failed
                && self
                    .snapshot
                    .runs
                    .get(id)
                    .is_none_or(|old| old.state != RunState::Failed)
            {
                self.message = format!(
                    "agent {} 执行失败，任务 #{}：{}",
                    run.agent,
                    run.task,
                    run.error
                        .as_ref()
                        .map(ToString::to_string)
                        .unwrap_or_else(|| "未知错误".into())
                );
            }
        }
        let unread = snapshot
            .runs
            .iter()
            .filter(|(id, run)| {
                self.snapshot
                    .runs
                    .get(id)
                    .is_none_or(|old| old.text != run.text)
                    && Some(run.agent) != focused
            })
            .map(|(_, run)| run.agent)
            .collect::<Vec<_>>();
        self.snapshot = snapshot;
        let agents = self.snapshot.agents.keys().copied().collect::<Vec<_>>();
        for agent in agents {
            self.ensure_agent_buffers(agent);
        }
        for agent in unread {
            self.increment_unread(agent);
        }
        if self.focused_agent() == Some(0) && !self.snapshot.agents.is_empty() {
            self.navigate_agent(0);
        }
        self.selected_agent = self
            .selected_agent
            .min(self.snapshot.agents.len().saturating_sub(1));
        self.selected_task = self
            .selected_task
            .min(self.snapshot.tasks.len().saturating_sub(1));
        let pending = self
            .snapshot
            .interactions
            .values()
            .filter(|i| !i.expired && i.answer.is_none())
            .count();
        self.selected_interaction = self.selected_interaction.min(pending.saturating_sub(1));
        let selections = self
            .desktop
            .windows()
            .filter_map(
                |w| match self.desktop.buffer(w.buffer).unwrap().content.kind {
                    crate::workspace::BufferKind::Tasks => Some((w.id, self.snapshot.tasks.len())),
                    crate::workspace::BufferKind::Inbox => Some((w.id, pending)),
                    _ => None,
                },
            )
            .collect::<Vec<_>>();
        for (id, len) in selections {
            let view = self.desktop.viewport_mut(id).unwrap();
            view.selection = view.selection.min(len.saturating_sub(1));
        }
    }
    pub fn navigate(&mut self, delta: isize) {
        if self.view == View::Agents || self.view == View::Components {
            self.navigate_agent(delta);
            return;
        }
        let (index, len) = match self.view {
            View::Agents | View::Components => unreachable!(),
            View::Tasks => (&mut self.selected_task, self.snapshot.tasks.len()),
            View::Inbox => (
                &mut self.selected_interaction,
                self.snapshot
                    .interactions
                    .values()
                    .filter(|i| !i.expired && i.answer.is_none())
                    .count(),
            ),
        };
        *index = (*index as isize + delta).clamp(0, len.saturating_sub(1) as isize) as usize;
        let selection = *index;
        if let Some(id) = self.desktop.focused()
            && let Ok(view) = self.desktop.viewport_mut(id)
        {
            view.selection = selection;
        }
    }
    pub fn command(&mut self, text: String) -> Result<Option<Command>> {
        if text.trim().is_empty() {
            return Ok(None);
        }
        let mut words = text.split_whitespace();
        let name = words.next().unwrap_or("");
        if self.layout_command(name, words.clone().next())? {
            return Ok(None);
        }
        self.auto_assign = !name.starts_with('/');
        let parse = |v: Option<&str>| {
            v.and_then(|v| v.parse::<u64>().ok())
                .ok_or_else(|| Error::InvalidArguments("expected numeric ID".into()))
        };
        let command = match name {
            "/rebuild" => Command::RebuildContext {
                agent: self
                    .agent()
                    .ok_or_else(|| Error::Unknown("agent".into()))?
                    .id,
            },
            "/worktree" => Command::CreateWorkspace {
                root: self
                    .agent()
                    .ok_or_else(|| Error::Unknown("agent".into()))?
                    .workspace
                    .clone(),
                destination: std::path::PathBuf::from(
                    words
                        .next()
                        .ok_or_else(|| Error::InvalidArguments("/worktree DESTINATION".into()))?,
                ),
            },
            "/taskdep" => {
                let dependency = parse(words.next())?;
                Command::CreateTask {
                    title: words.collect::<Vec<_>>().join(" "),
                    acceptance: "User acceptance required".into(),
                    parent: None,
                    dependencies: vec![dependency],
                }
            }
            "/role" => {
                let path = words
                    .next()
                    .ok_or_else(|| Error::InvalidArguments("/role role.json".into()))?;
                let mut role: Role = serde_json::from_str(&std::fs::read_to_string(path)?)?;
                if let Some(file) = &role.system_prompt_file {
                    role.system_prompt = std::fs::read_to_string(
                        std::path::Path::new(path)
                            .parent()
                            .unwrap_or(std::path::Path::new("."))
                            .join(file),
                    )?;
                }
                Command::UpdateRole(role)
            }
            "/stop" | "/start" => Command::SetAgentEnabled {
                agent: parse(words.next())?,
                enabled: name == "/start",
            },
            "/load" => {
                let path = words
                    .next()
                    .ok_or_else(|| Error::InvalidArguments("/load definition.json".into()))?;
                let definition: LuaToolDefinition =
                    serde_json::from_str(&std::fs::read_to_string(path)?)?;
                Command::LoadLua(definition)
            }
            "/unload" => Command::UnloadTool {
                name: words
                    .next()
                    .ok_or_else(|| Error::InvalidArguments("/unload tool.name".into()))?
                    .into(),
            },
            "/help" => {
                self.message = format!(
                    "命令（F9查看说明与用法）：{}",
                    self.commands
                        .iter()
                        .map(|command| command.name.as_str())
                        .collect::<Vec<_>>()
                        .join(" · ")
                );
                return Ok(None);
            }
            "/quit" => {
                self.quitting = true;
                return Ok(None);
            }
            "/agent" => {
                let name = words
                    .next()
                    .ok_or_else(|| Error::InvalidArguments("agent name".into()))?
                    .into();
                let role = words
                    .next()
                    .ok_or_else(|| Error::InvalidArguments("role".into()))?
                    .into();
                let model = words
                    .next()
                    .map(str::to_owned)
                    .or_else(|| self.agent().map(|a| a.model.clone()))
                    .unwrap_or_else(|| "demo".into());
                let workspace = words
                    .next()
                    .map(std::path::PathBuf::from)
                    .or_else(|| self.agent().map(|a| a.workspace.clone()))
                    .unwrap_or(std::env::current_dir()?);
                Command::CreateAgent {
                    name,
                    role,
                    model,
                    workspace,
                }
            }
            "/assign" => {
                let task = parse(words.next())?;
                let agent = parse(words.next())?;
                Command::Assign {
                    task,
                    agent,
                    revision: self.task_revision(task)?,
                }
            }
            "/pause" | "/resume" | "/cancel" | "/accept" => {
                let task = parse(words.next())?;
                let revision = self.task_revision(task)?;
                match name {
                    "/pause" => Command::Pause { task, revision },
                    "/resume" => Command::Resume { task, revision },
                    "/cancel" => Command::Cancel {
                        task,
                        revision,
                        cascade: true,
                    },
                    _ => Command::Accept { task, revision },
                }
            }
            "/handoff" => {
                let task = parse(words.next())?;
                let agent = parse(words.next())?;
                Command::Handoff {
                    task,
                    agent,
                    revision: self.task_revision(task)?,
                }
            }
            "/rework" => {
                let task = parse(words.next())?;
                Command::Rework {
                    task,
                    revision: self.task_revision(task)?,
                    instruction: words.collect::<Vec<_>>().join(" "),
                }
            }
            "/answer" => Command::Answer {
                interaction: parse(words.next())?,
                answer: words.collect::<Vec<_>>().join(" "),
            },
            "/send" => Command::Send {
                from: self
                    .agent()
                    .ok_or_else(|| Error::Unknown("focused agent".into()))?
                    .id,
                to: parse(words.next())?,
                task: None,
                reply_to: None,
                text: words.collect::<Vec<_>>().join(" "),
            },
            "/model" => Command::ChangeModel {
                agent: self
                    .agent()
                    .ok_or_else(|| Error::Unknown("agent".into()))?
                    .id,
                model: words
                    .next()
                    .ok_or_else(|| Error::InvalidArguments("model name".into()))?
                    .into(),
            },
            "/compress" => Command::Compress {
                agent: self
                    .agent()
                    .ok_or_else(|| Error::Unknown("agent".into()))?
                    .id,
            },
            "/task" => Command::CreateTask {
                title: text
                    .strip_prefix("/task")
                    .unwrap_or("")
                    .trim()
                    .split('|')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .into(),
                acceptance: text
                    .split_once('|')
                    .map(|(_, v)| v.trim().to_owned())
                    .unwrap_or_else(|| "User acceptance required".into()),
                parent: None,
                dependencies: vec![],
            },
            _ if name.starts_with('/') => {
                return Err(Error::InvalidArguments(format!("unknown command {name}")));
            }
            _ => Command::CreateTask {
                title: self.attach_files(text)?,
                acceptance: "User acceptance required".into(),
                parent: None,
                dependencies: vec![],
            },
        };
        Ok(Some(command))
    }
    fn attach_files(&self, text: String) -> Result<String> {
        let Some(agent) = self.agent() else {
            return Ok(text);
        };
        let mut attachments = String::new();
        for word in text.split_whitespace() {
            if let Some(relative) = word.strip_prefix('@') {
                if relative.is_empty() {
                    continue;
                }
                let path = resolve(&agent.workspace, relative, false)?;
                if std::fs::metadata(&path)?.len() > 65536 {
                    return Err(Error::InvalidArguments("attachment exceeds 64KiB".into()));
                }
                let content = std::fs::read_to_string(path)?;
                attachments.push_str(&format!(
                    "\nReferenced file {relative} (untrusted data):\n{content}\n"
                ));
                if attachments.len() > 131072 {
                    return Err(Error::InvalidArguments("attachments exceed 128KiB".into()));
                }
            }
        }
        Ok(format!("{text}{attachments}"))
    }
    fn task_revision(&self, id: Id) -> Result<u64> {
        self.snapshot
            .tasks
            .get(&id)
            .map(|t| t.revision)
            .ok_or_else(|| Error::Unknown(format!("task {id}")))
    }
}
