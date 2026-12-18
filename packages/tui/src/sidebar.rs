//! 左侧会话与 Agent 目录；搜索与选择以业务身份保存。
use crate::{BufferKind, Ui};
use magumu_session_api::{Agent, Id, Result, RunState, Snapshot};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Agent(Id),
    Group(Id),
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Tab {
    #[default]
    Conversations,
    Agents,
}
/// 目录实际读取的字段；流式正文和历史始终留在快照中。
#[derive(PartialEq, Eq)]
struct Input {
    tab: Tab,
    query: String,
    searching: bool,
    selected: Option<Target>,
    locale: u64,
    agents: Vec<AgentInput>,
    groups: Vec<(Id, String)>,
}
#[derive(PartialEq, Eq)]
struct AgentInput {
    id: Id,
    name: String,
    role: String,
    status: Status,
    unread: usize,
}
/// 侧栏行和投影缓存共用的会话状态。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Idle,
    Running,
    Waiting,
    Failed,
    Unavailable,
    Disabled,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "IDLE",
            Self::Running => "RUN",
            Self::Waiting => "WAIT",
            Self::Failed => "FAILED",
            Self::Unavailable => "工作区不可用",
            Self::Disabled => "OFF",
        }
    }

    pub fn highlight(self) -> &'static str {
        match self {
            Self::Idle => "sidebar.idle",
            Self::Running => "diagnostic.warning",
            Self::Waiting => "sidebar.waiting",
            Self::Failed | Self::Unavailable => "diagnostic.error",
            Self::Disabled => "ui.muted",
        }
    }
}
#[derive(Default)]
pub(crate) struct Sidebar {
    input: Option<Input>,
    pub generation: u64,
    pub sync_stamps:
        std::collections::BTreeMap<crate::framework::BufferId, u64>,
    pub tab: Tab,
    pub query: String,
    pub searching: bool,
    selected: [Option<Target>; 2],
}
impl Sidebar {
    fn slot(&self) -> usize {
        usize::from(self.tab == Tab::Agents)
    }
    pub fn selected(&self) -> Option<Target> {
        self.selected[self.slot()]
    }
    pub fn targets(&self, snapshot: &Snapshot) -> Vec<Target> {
        let query = self.query.to_lowercase();
        let mut targets: Vec<_> = snapshot
            .agents
            .values()
            .filter(|a| {
                format!("{} {} {}", a.id, a.name, a.role)
                    .to_lowercase()
                    .contains(&query)
            })
            .map(|a| Target::Agent(a.id))
            .collect();
        if self.tab == Tab::Conversations {
            targets.extend(
                snapshot
                    .collaboration
                    .groups
                    .iter()
                    .filter(|g| {
                        format!("{} {}", g.id, g.name)
                            .to_lowercase()
                            .contains(&query)
                    })
                    .map(|g| Target::Group(g.id)),
            );
        }
        targets
    }
    pub fn reconcile(&mut self, snapshot: &Snapshot) {
        let targets = self.targets(snapshot);
        if !self
            .selected()
            .is_some_and(|target| targets.contains(&target))
            && let Some(target) = targets.first()
        {
            let slot = self.slot();
            self.selected[slot] = Some(*target);
        }
    }
    pub fn select(&mut self, target: Target) {
        let slot = self.slot();
        self.selected[slot] = Some(target);
    }
    pub fn heading(&self) -> String {
        let tabs = match self.tab {
            Tab::Conversations => "会话列表 · Agents",
            Tab::Agents => "会话列表 · [Agents]",
        };
        if self.searching {
            let text = if self.query.is_empty() {
                "输入名称或 ID"
            } else {
                &self.query
            };
            format!("{tabs}\n搜索：{text}")
        } else {
            tabs.into()
        }
    }
}
impl Ui {
    pub(crate) fn sidebar_generation(&mut self) -> u64 {
        let input = Input {
            tab: self.sidebar.tab,
            query: self.sidebar.query.clone(),
            searching: self.sidebar.searching,
            selected: self.sidebar.selected(),
            locale: self.locale_revision,
            agents: self
                .snapshot
                .agents
                .values()
                .map(|agent| AgentInput {
                    id: agent.id,
                    name: agent.name.clone(),
                    role: agent.role.clone(),
                    status: self.sidebar_status(agent),
                    unread: self.unread(agent.id),
                })
                .collect(),
            groups: self
                .snapshot
                .collaboration
                .groups
                .iter()
                .map(|group| (group.id, group.name.clone()))
                .collect(),
        };
        if self.sidebar.input.as_ref() != Some(&input) {
            self.sidebar.input = Some(input);
            self.sidebar.generation = self.sidebar.generation.wrapping_add(1);
        }
        self.sidebar.generation
    }
    pub(crate) fn sidebar_status(&self, agent: &Agent) -> Status {
        if self.snapshot.workspace_failures.contains_key(&agent.id) {
            return Status::Unavailable;
        }
        let current = agent.current;
        let latest = self.snapshot.runs.values().rev().find(|run| {
            run.agent == agent.id
                && current.is_none_or(|task| run.task == task)
                && self
                    .snapshot
                    .run_sessions
                    .get(&run.id)
                    .is_none_or(|session| *session == agent.session)
        });
        match (current, latest.map(|run| &run.state)) {
            (Some(_), Some(RunState::AwaitingInput)) => Status::Waiting,
            (Some(_), _) => Status::Running,
            (None, _) if !agent.enabled => Status::Disabled,
            (None, Some(RunState::Failed | RunState::Interrupted)) => {
                Status::Failed
            }
            (None, _) => Status::Idle,
        }
    }
    pub(crate) fn sidebar_refresh(&mut self) {
        self.sidebar.reconcile(&self.snapshot);
        let selected = self
            .sidebar
            .targets(&self.snapshot)
            .iter()
            .position(|target| Some(*target) == self.sidebar.selected())
            .unwrap_or(0);
        let windows: Vec<_> = self
            .desktop
            .windows()
            .filter(|w| {
                self.desktop
                    .buffer(w.buffer)
                    .is_some_and(|b| b.content.kind == BufferKind::Agents)
            })
            .map(|w| w.id)
            .collect();
        for window in windows {
            if let Ok(view) = self.desktop.viewport_mut(window) {
                view.selection = selected;
            }
        }
        self.content_generation = self.content_generation.wrapping_add(1);
    }
    pub(crate) fn sidebar_cycle(&mut self) {
        self.sidebar.tab = match self.sidebar.tab {
            Tab::Conversations => Tab::Agents,
            Tab::Agents => Tab::Conversations,
        };
        self.sidebar_refresh();
    }
    pub(crate) fn sidebar_select(&mut self, index: usize) -> Result<()> {
        let Some(target) =
            self.sidebar.targets(&self.snapshot).get(index).copied()
        else {
            return Ok(());
        };
        self.sidebar.select(target);
        self.sidebar_refresh();
        if self.sidebar.searching {
            return Ok(());
        }
        self.sidebar_open(target)
    }
    fn sidebar_open(&mut self, target: Target) -> Result<()> {
        match target {
            Target::Agent(id) => {
                let Some(index) =
                    self.snapshot.agents.keys().position(|agent| *agent == id)
                else {
                    return Ok(());
                };
                self.select_agent(index, true)
            }
            Target::Group(id) => {
                if let Some(window) = self.group_composer_window(id) {
                    let tab = self
                        .desktop
                        .tabs()
                        .find(|tab| {
                            self.desktop.member(tab.id, window).is_some()
                        })
                        .map(|tab| tab.id);
                    if let Some(tab) = tab {
                        self.desktop.select_tab(tab).map_err(|error| {
                            magumu_session_api::Error::InvalidTransition(
                                error.to_string(),
                            )
                        })?;
                        return self.focus_window(window);
                    }
                }
                self.group_open(id)?;
                Ok(())
            }
        }
    }
    pub(crate) fn sidebar_move(&mut self, delta: isize) -> Result<()> {
        let targets = self.sidebar.targets(&self.snapshot);
        if targets.is_empty() {
            return Ok(());
        }
        let current = targets
            .iter()
            .position(|target| Some(*target) == self.sidebar.selected())
            .unwrap_or(0);
        self.sidebar_select(
            current.saturating_add_signed(delta).min(targets.len() - 1),
        )
    }
    pub(crate) fn sidebar_search_exit(&mut self) -> Result<()> {
        let target = self
            .sidebar
            .targets(&self.snapshot)
            .into_iter()
            .find(|target| Some(*target) == self.sidebar.selected());
        self.sidebar.searching = false;
        self.sidebar.query.clear();
        self.sidebar_refresh();
        if let Some(target) = target {
            self.sidebar_open(target)?;
        }
        Ok(())
    }
}
#[cfg(test)]
#[path = "sidebar/flicker_tests.rs"]
mod flicker_tests;
#[cfg(test)]
#[path = "sidebar/tests.rs"]
mod tests;
