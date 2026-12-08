//! 左侧会话与 Agent 目录；搜索与选择以业务身份保存。
use crate::{BufferKind, Ui};
use magumu_session_api::{Id, Result, Snapshot};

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
#[derive(Default)]
pub(crate) struct Sidebar {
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
            if let Some(view) = self.desktop.window(window) {
                let buffer = view.buffer;
                self.wrap_cache
                    .borrow_mut()
                    .retain(|key, _| key.0 != buffer);
                self.block_layouts
                    .borrow_mut()
                    .retain(|key, _| key.0 != buffer);
            }
            self.document_frames.remove(&window);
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
#[path = "sidebar/tests.rs"]
mod tests;
