//! 临时旁路视图拥有窗口映射；只消费快照和桌面能力。
use crate::{AppBuffer, BufferKind, framework::*};
use magumu_session_api::{Id, Snapshot};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Views {
    seen: BTreeSet<Id>,
    buffers: BTreeMap<Id, BufferId>,
    origins: BTreeMap<Id, (WindowId, BufferId)>,
    drafts: BTreeMap<(Id, Id), BufferId>,
}

impl Views {
    pub(super) fn new(snapshot: &Snapshot) -> Self {
        Self {
            seen: snapshot
                .subagents
                .values()
                .map(|d| d.agent.session)
                .collect(),
            ..Default::default()
        }
    }

    pub(super) fn remember(&mut self, desktop: &Desktop<AppBuffer>, agent: Id) {
        let Some(tab) = desktop.active_tab().and_then(|id| desktop.tab(id))
        else {
            return;
        };
        let matches = |window: &&Window| {
            tab.members.contains_key(&window.id)
                && std::iter::once(&window.buffer)
                    .chain(window.buffer_tabs.iter().flatten())
                    .any(|id| {
                        desktop.buffer(*id).is_some_and(|buffer| {
                            buffer.content.kind == BufferKind::Conversation
                                && buffer.content.agent == Some(agent)
                        })
                    })
        };
        let origin = desktop
            .focused()
            .and_then(|id| desktop.window(id))
            .filter(matches)
            .or_else(|| desktop.windows().find(matches));
        if let Some(window) = origin {
            self.origins.insert(agent, (window.id, window.buffer));
        }
    }

    pub(super) fn request(
        &mut self,
        desktop: &mut Desktop<AppBuffer>,
        snapshot: &Snapshot,
        agent: Id,
        opening: bool,
    ) -> FrameworkResult<()> {
        self.remember(desktop, agent);
        let Some(owner) = snapshot.agents.get(&agent) else {
            return Ok(());
        };
        if let Some(domain) = snapshot.subagents.values().find(|domain| {
            domain.read_only
                && domain.owner_agent == Some(agent)
                && domain.owner_session == Some(owner.session)
        }) {
            if !self.buffers.get(&domain.agent.session).is_some_and(|id| {
                desktop.windows().any(|window| window.buffer == *id)
            }) {
                self.seen.remove(&domain.agent.session);
            }
            return self.sync(desktop, snapshot);
        }
        if !opening {
            return Ok(());
        }
        let key = (agent, owner.session);
        if self.drafts.get(&key).is_some_and(|id| {
            desktop.windows().any(|window| window.buffer == *id)
        }) {
            return Ok(());
        }
        let Some((origin, _)) = self.origins.get(&agent).copied() else {
            return Ok(());
        };
        let buffer = open(desktop, origin, owner.session)?;
        desktop.update_buffer(buffer, |content| {
            content.lines = vec!["使用 /btw 问题 发起只读支线提问。".into()];
        })?;
        self.drafts.insert(key, buffer);
        Ok(())
    }

    pub(super) fn sync(
        &mut self,
        desktop: &mut Desktop<AppBuffer>,
        snapshot: &Snapshot,
    ) -> FrameworkResult<()> {
        let released = self
            .buffers
            .keys()
            .copied()
            .filter(|run| {
                !snapshot
                    .subagents
                    .values()
                    .any(|domain| domain.agent.session == *run)
            })
            .collect::<Vec<_>>();
        for run in released {
            if let Some(buffer) = self.buffers.remove(&run) {
                let windows = desktop
                    .windows()
                    .filter(|window| window.buffer == buffer)
                    .map(|window| window.id)
                    .collect::<Vec<_>>();
                for window in windows {
                    desktop.close_window(window)?;
                }
            }
        }
        for domain in snapshot.subagents.values().filter(|d| d.read_only) {
            let Some(run) = snapshot.runs.get(&domain.run) else {
                continue;
            };
            if self.seen.insert(domain.agent.session) {
                let owner = domain.owner_agent.or_else(|| {
                    domain.parent_run.and_then(|id| {
                        snapshot.runs.get(&id).map(|run| run.agent)
                    })
                });
                if let Some((window, expected)) =
                    owner.and_then(|owner| self.origins.get(&owner).copied())
                    && desktop
                        .window(window)
                        .is_some_and(|window| window.buffer == expected)
                    && desktop
                        .active_tab()
                        .and_then(|id| desktop.tab(id))
                        .is_some_and(|tab| tab.members.contains_key(&window))
                {
                    let draft = owner
                        .zip(domain.owner_session)
                        .and_then(|key| self.drafts.remove(&key))
                        .filter(|id| desktop.buffer(*id).is_some());
                    let buffer = match draft {
                        Some(buffer) => {
                            desktop.buffer_mut(buffer).unwrap().title =
                                format!("BTW #{}", domain.agent.session);
                            buffer
                        }
                        None => open(desktop, window, domain.agent.session)?,
                    };
                    self.buffers.insert(domain.agent.session, buffer);
                }
            }
            let Some(buffer) = self.buffers.get(&domain.agent.session).copied()
            else {
                continue;
            };
            let Some(current) = desktop.buffer(buffer) else {
                continue;
            };
            let question = snapshot
                .sessions
                .get(&domain.agent.session)
                .and_then(|session| {
                    session
                        .messages
                        .iter()
                        .filter(|message| {
                            message.run.is_some_and(|id| {
                                snapshot.run_sessions.get(&id)
                                    == Some(&domain.agent.session)
                            }) && matches!(
                                message.role.as_str(),
                                "user" | "assistant"
                            ) && !(message.run == Some(run.id)
                                && message.role == "assistant")
                        })
                        .map(|message| {
                            format!(
                                "{}\n{}",
                                message.role,
                                bounded(&message.content)
                            )
                        })
                        .reduce(|left, right| format!("{left}\n\n{right}"))
                })
                .unwrap_or_default();
            let mut text = format!(
                "临时支线 · BTW #{} · {:?}\n\n你\n{}\n\n回答\n{}",
                run.id,
                run.state,
                bounded(&question),
                bounded(&run.text),
            );
            if let Some(error) = &run.error {
                text.push_str(&format!("\n\n错误 · {error}"));
            }
            if current.content.text() == text {
                continue;
            }
            let lines = text
                .lines()
                .map(|line| {
                    line.chars()
                        .filter(|c| !c.is_control() || *c == '\t')
                        .collect::<String>()
                        .into()
                })
                .collect();
            desktop.update_buffer(buffer, |content| content.lines = lines)?;
        }
        self.buffers
            .retain(|_, buffer| desktop.buffer(*buffer).is_some());
        Ok(())
    }
}

fn bounded(text: &str) -> &str {
    let mut end = text.len().min(512 * 1024);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

pub(crate) fn escape(ui: &crate::Ui) -> Option<magumu_session_api::Command> {
    let tab = ui.desktop.tab(ui.desktop.active_tab()?)?;
    let focused = ui.desktop.focused()?;
    let owner = ui.agent();
    ui.snapshot
        .subagents
        .values()
        .filter(|domain| domain.read_only)
        .find(|domain| {
            let title = format!("BTW #{}", domain.agent.session);
            ui.desktop.windows().any(|window| {
                tab.members.contains_key(&window.id)
                    && ui
                        .desktop
                        .buffer(window.buffer)
                        .is_some_and(|buffer| buffer.title == title)
                    && (window.id == focused
                        || owner.is_some_and(|owner| {
                            domain.owner_agent == Some(owner.id)
                                && domain.owner_session == Some(owner.session)
                        }))
            })
        })
        .map(|domain| magumu_session_api::Command::CloseBtw { run: domain.run })
}

fn open(
    desktop: &mut Desktop<AppBuffer>,
    origin: WindowId,
    run: Id,
) -> FrameworkResult<BufferId> {
    let window =
        desktop.split(origin, Axis::Horizontal, SplitSize::Percent(50))?;
    let buffer =
        desktop.create_buffer(format!("BTW #{run}"), AppBuffer::extension());
    desktop.bind(window, buffer)?;
    // 分割复制的主会话引用及时释放，支线窗口只持有自己的内容。
    desktop.set_buffer_tabs(window, Some(vec![buffer]))?;
    desktop.viewport_mut(window)?.follow = true;
    Ok(buffer)
}
