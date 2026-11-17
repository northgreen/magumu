use crate::editor::Editor;
use next_agent::*;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Agents,
    Tasks,
    Inbox,
    Components,
}
pub struct Pane {
    pub editor: Editor,
    pub scroll: u16,
    pub unread: usize,
    pub follow: bool,
    pub(crate) completion: crate::commands::Completion,
}
impl Default for Pane {
    fn default() -> Self {
        Self {
            editor: Editor::default(),
            scroll: 0,
            unread: 0,
            follow: true,
            completion: Default::default(),
        }
    }
}
pub struct Ui {
    pub snapshot: Snapshot,
    pub selected_agent: usize,
    pub selected_task: usize,
    pub selected_interaction: usize,
    pub tab: Tab,
    pub panes: BTreeMap<Id, Pane>,
    pub message: String,
    pub detail: bool,
    pub detail_kind: u8,
    pub detail_scroll: u16,
    pub quitting: bool,
    pub auto_assign: bool,
}
impl Ui {
    pub fn new(snapshot: Snapshot) -> Self {
        Self {
            snapshot,
            selected_agent: 0,
            selected_task: 0,
            selected_interaction: 0,
            tab: Tab::Agents,
            panes: BTreeMap::new(),
            message:
                "/help for commands · Alt+1 Agents · Alt+2 Tasks · Alt+3 Inbox · Alt+4 Runtime"
                    .into(),
            detail: false,
            detail_kind: 5,
            detail_scroll: 0,
            quitting: false,
            auto_assign: false,
        }
    }
    pub fn agent(&self) -> Option<&Agent> {
        self.snapshot.agents.values().nth(self.selected_agent)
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
    pub fn pane(&mut self) -> &mut Pane {
        let id = self.agent().map(|a| a.id).unwrap_or(0);
        self.panes.entry(id).or_default()
    }
    pub fn update(&mut self, snapshot: Snapshot) {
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
            if self
                .snapshot
                .runs
                .get(id)
                .is_none_or(|old| old.text != run.text)
                && Some(run.agent) != focused
            {
                self.panes.entry(run.agent).or_default().unread += 1;
            }
        }
        self.snapshot = snapshot;
        self.selected_agent = self
            .selected_agent
            .min(self.snapshot.agents.len().saturating_sub(1));
        self.selected_task = self
            .selected_task
            .min(self.snapshot.tasks.len().saturating_sub(1));
    }
    pub fn navigate(&mut self, delta: isize) {
        let (index, len) = match self.tab {
            Tab::Agents | Tab::Components => (&mut self.selected_agent, self.snapshot.agents.len()),
            Tab::Tasks => (&mut self.selected_task, self.snapshot.tasks.len()),
            Tab::Inbox => (
                &mut self.selected_interaction,
                self.snapshot
                    .interactions
                    .values()
                    .filter(|i| !i.expired && i.answer.is_none())
                    .count(),
            ),
        };
        *index = (*index as isize + delta).clamp(0, len.saturating_sub(1) as isize) as usize;
        if self.tab == Tab::Agents {
            self.pane().unread = 0;
        }
    }
    pub fn command(&mut self, text: String) -> Result<Option<Command>> {
        if text.trim().is_empty() {
            return Ok(None);
        }
        let mut words = text.split_whitespace();
        let name = words.next().unwrap_or("");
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
                self.message="/agent NAME ROLE [MODEL] · /task TEXT · /assign TASK AGENT · /pause TASK · /resume TASK · /cancel TASK · /handoff TASK AGENT · /accept TASK · /rework TASK TEXT · /answer ID TEXT · /send AGENT TEXT · /model NAME · /compress · /quit".into();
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
