//! 临时旁路视图拥有窗口映射；只消费快照和桌面能力。
use crate::{AppBuffer, BufferKind, framework::*};
use magumu_orchestration::{Id, Snapshot};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Views {
    seen: BTreeSet<Id>,
    buffers: BTreeMap<Id, BufferId>,
    origins: BTreeMap<Id, (WindowId, BufferId)>,
}

impl Views {
    pub(super) fn new(snapshot: &Snapshot) -> Self {
        Self {
            seen: snapshot.subagents.keys().copied().collect(),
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

    pub(super) fn sync(
        &mut self,
        desktop: &mut Desktop<AppBuffer>,
        snapshot: &Snapshot,
    ) -> FrameworkResult<()> {
        for domain in snapshot.subagents.values().filter(|d| d.read_only) {
            let Some(run) = snapshot.runs.get(&domain.run) else {
                continue;
            };
            if self.seen.insert(domain.run) {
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
                    let buffer = open(desktop, window, domain.run)?;
                    self.buffers.insert(domain.run, buffer);
                }
            }
            let Some(buffer) = self.buffers.get(&domain.run).copied() else {
                continue;
            };
            let Some(current) = desktop.buffer(buffer) else {
                continue;
            };
            let question = snapshot
                .sessions
                .get(&domain.agent.session)
                .and_then(|session| {
                    session.messages.iter().find(|message| {
                        message.run == Some(run.id) && message.role == "user"
                    })
                })
                .map_or("", |message| message.content.as_str());
            let mut text = format!(
                "临时支线 · BTW #{} · {:?}\n\n你\n{}\n\n回答\n{}",
                run.id,
                run.state,
                bounded(question),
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
