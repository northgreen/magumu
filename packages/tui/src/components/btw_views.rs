//! 临时旁路视图拥有窗口映射；只消费快照和桌面能力。
use crate::{AppBuffer, BufferKind, framework::*};
use magumu_session_api::{Id, Snapshot};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Copy)]
pub(crate) struct Submission {
    pub(super) owner: (Id, Id),
    buffer: BufferId,
}

#[derive(Default)]
pub(super) struct Views {
    seen: BTreeSet<Id>,
    buffers: BTreeMap<Id, BufferId>,
    origins: BTreeMap<Id, (WindowId, BufferId)>,
    drafts: BTreeMap<(Id, Id), BufferId>,
    queued: VecDeque<Submission>,
    accepted: BTreeMap<Id, Submission>,
    runs: BTreeMap<Id, Id>,
    closing: BTreeSet<Id>,
}

impl Views {
    pub(crate) fn take_submission(&mut self, agent: Id) -> Option<Submission> {
        let index = self.queued.iter().position(|s| s.owner.0 == agent)?;
        self.queued.remove(index)
    }

    pub(crate) fn confirmed(
        &mut self,
        submission: Submission,
        run: Id,
    ) -> Option<Id> {
        let live = self.drafts.get(&submission.owner)
            == Some(&submission.buffer)
            || self.buffers.values().any(|id| *id == submission.buffer);
        if !live {
            return Some(run);
        }
        self.accepted.insert(run, submission);
        None
    }

    /// 以全部布局页的真实展示引用决定临时内容寿命。
    pub(super) fn reap(
        &mut self,
        desktop: &mut Desktop<AppBuffer>,
    ) -> FrameworkResult<Vec<Id>> {
        let released = self
            .buffers
            .iter()
            .filter(|(_, buffer)| !displayed(desktop, **buffer))
            .map(|(session, buffer)| (*session, *buffer))
            .collect::<Vec<_>>();
        let mut close = Vec::new();
        for (session, buffer) in released {
            release(desktop, buffer)?;
            self.buffers.remove(&session);
            self.closing.insert(session);
            if let Some(run) = self.runs.remove(&session) {
                close.push(run);
            }
        }
        let drafts = self
            .drafts
            .iter()
            .filter(|(_, buffer)| !displayed(desktop, **buffer))
            .map(|(owner, buffer)| (*owner, *buffer))
            .collect::<Vec<_>>();
        for (owner, buffer) in drafts {
            release(desktop, buffer)?;
            self.drafts.remove(&owner);
            self.origins.remove(&owner.0);
            let accepted = self
                .accepted
                .iter()
                .filter(|(_, s)| s.buffer == buffer)
                .map(|(run, _)| *run)
                .collect::<Vec<_>>();
            for run in accepted {
                self.accepted.remove(&run);
                close.push(run);
            }
        }
        Ok(close)
    }

    pub(super) fn close(
        &mut self,
        desktop: &mut Desktop<AppBuffer>,
        run: Id,
    ) -> FrameworkResult<()> {
        let session = self
            .runs
            .iter()
            .find(|(_, id)| **id == run)
            .map(|(session, _)| *session);
        if let Some(session) = session {
            self.closing.insert(session);
            self.runs.remove(&session);
            if let Some(buffer) = self.buffers.remove(&session) {
                release(desktop, buffer)?;
            }
        }
        Ok(())
    }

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
        self.origins.remove(&agent);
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
        let key = (agent, owner.session);
        let existing = snapshot
            .subagents
            .values()
            .find(|domain| {
                domain.read_only
                    && domain.owner_agent == Some(agent)
                    && domain.owner_session == Some(owner.session)
                    && !self.closing.contains(&domain.agent.session)
                    && self.buffers.contains_key(&domain.agent.session)
            })
            .and_then(|domain| self.buffers.get(&domain.agent.session).copied())
            .or_else(|| self.drafts.get(&key).copied());
        if let Some(buffer) = existing {
            if !opening {
                self.queued.push_back(Submission { owner: key, buffer });
            }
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
        if !opening {
            self.queued.push_back(Submission { owner: key, buffer });
        }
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
                release(desktop, buffer)?;
                self.runs.remove(&run);
                self.closing.insert(run);
            }
        }
        for domain in snapshot.subagents.values().filter(|d| d.read_only) {
            let Some(run) = snapshot.runs.get(&domain.run) else {
                continue;
            };
            if self.closing.contains(&domain.agent.session) {
                continue;
            }
            self.runs.insert(domain.agent.session, domain.run);
            if self.seen.contains(&domain.agent.session) {
                self.accepted.remove(&domain.run);
            }
            if !self.seen.contains(&domain.agent.session) {
                let Some(submission) = self.accepted.remove(&domain.run) else {
                    continue;
                };
                if domain.owner_agent.zip(domain.owner_session)
                    != Some(submission.owner)
                    || self.drafts.get(&submission.owner)
                        != Some(&submission.buffer)
                {
                    continue;
                }
                self.seen.insert(domain.agent.session);
                let buffer = submission.buffer;
                self.accepted.retain(|_, s| s.buffer != buffer);
                self.drafts.remove(&submission.owner);
                if let Some(buffer) = desktop.buffer_mut(buffer) {
                    buffer.title = format!("BTW #{}", domain.agent.session);
                }
                self.buffers.insert(domain.agent.session, buffer);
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

fn displayed(desktop: &Desktop<AppBuffer>, buffer: BufferId) -> bool {
    desktop.tabs().any(|tab| {
        tab.members.keys().any(|id| {
            desktop
                .window(*id)
                .is_some_and(|window| window.holds_buffer(buffer))
        })
    })
}

fn release(
    desktop: &mut Desktop<AppBuffer>,
    buffer: BufferId,
) -> FrameworkResult<()> {
    if desktop.buffer(buffer).is_some() {
        desktop.release_buffer_views(buffer)?;
    }
    Ok(())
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

#[cfg(test)]
mod lifecycle_tests {
    use super::*;

    fn setup() -> (Desktop<AppBuffer>, TabId, WindowId, BufferId) {
        let mut desktop = Desktop::default();
        let buffer = desktop.create_buffer("parent", AppBuffer::extension());
        let tab = desktop.create_tab("parent");
        let window = desktop.add_tiled(tab, buffer, true).unwrap();
        (desktop, tab, window, buffer)
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(24))]

        #[test]
        fn last_display_releases_branch_across_tabs(
            run in 1u64..100000, session in 100001u64..200000,
            close in 0u8..4, hidden in proptest::bool::ANY,
        ) {
            let (mut desktop, tab, origin, parent) = setup();
            let buffer = open(&mut desktop, origin, session).unwrap();
            let window = desktop.windows()
                .find(|w| w.buffer == buffer).unwrap().id;
            let other = desktop.inherit_tab("shared").unwrap();
            if hidden {
                desktop.set_buffer_tabs(window, Some(vec![parent, buffer]))
                    .unwrap();
                desktop.bind(window, parent).unwrap();
            }
            let mut views = Views::default();
            views.buffers.insert(session, buffer);
            views.runs.insert(session, run);
            desktop.detach_tab_window(tab, window).unwrap();
            proptest::prop_assert!(
                views.reap(&mut desktop).unwrap().is_empty());
            match close {
                0 => desktop.close_window(window).unwrap(),
                1 => desktop.close_tab(other).unwrap(),
                2 => desktop.detach_tab_window(other, window).unwrap(),
                _ => desktop.close_window_buffer(window, buffer).unwrap(),
            }
            proptest::prop_assert_eq!(
                views.reap(&mut desktop).unwrap(), vec![run]);
            proptest::prop_assert!(desktop.buffer(buffer).is_none());
            proptest::prop_assert!(desktop.buffer(parent).is_some());
            proptest::prop_assert!(views.closing.contains(&session));
            proptest::prop_assert!(
                views.reap(&mut desktop).unwrap().is_empty());
        }

        #[test]
        fn late_creation_cancels_old_ticket_and_keeps_reopened_empty(
            owner in 1u64..100000, session in 100001u64..200000,
            run in 200001u64..300000,
        ) {
            let (mut desktop, _, origin, _) = setup();
            let old = open(&mut desktop, origin, session).unwrap();
            let mut views = Views::default();
            let key = (owner, session);
            views.drafts.insert(key, old);
            let submission = Submission { owner: key, buffer: old };
            desktop.release_buffer_views(old).unwrap();
            proptest::prop_assert!(
                views.reap(&mut desktop).unwrap().is_empty());
            let fresh = open(&mut desktop, origin, session).unwrap();
            views.drafts.insert(key, fresh);
            proptest::prop_assert_eq!(
                views.confirmed(submission, run), Some(run));
            proptest::prop_assert_eq!(views.drafts.get(&key), Some(&fresh));
            proptest::prop_assert!(desktop.buffer(fresh).unwrap()
                .content.text().is_empty());
            proptest::prop_assert!(views.accepted.is_empty());
        }
    }
}
