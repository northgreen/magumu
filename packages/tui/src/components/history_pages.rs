//! 原 UI owner 下的会话来源分页和后台读取生命周期。
mod authorized;
pub(crate) mod detail;
mod loading;
mod navigation;
mod projection;
pub(crate) mod tool;
mod window;

pub(crate) use navigation::{action, layout_ready, page, projected, scroll};
pub(crate) use projection::{
    DisplaySource, View, archived, at_tail, build, managed_agent,
    markdown_sources,
};

use crate::framework::{BufferId, WindowId};
use crate::history_pages::{HistoryPages, Limits, PageId};
use crate::state::Ui;
use composition_compat::GuestContext;
use composition_host::Application;
use magumu_session_api::history::HistoryScope;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

const LIMITS: Limits = Limits {
    metadata_bytes: 128 * 1024,
    body_bytes: 512 * 1024,
    max_inflight: 2,
};

#[derive(Clone, Copy)]
enum Intent {
    Head,
    Tail,
    Refresh,
    Adjacent(bool),
    Recheck,
}

impl Intent {
    fn fresh(self) -> bool {
        matches!(self, Self::Head | Self::Tail | Self::Refresh)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SliceId {
    metadata: PageId,
    body: PageId,
}

#[derive(Clone, Copy, Default)]
struct Edges {
    older: bool,
    newer: bool,
}

impl Edges {
    fn has_more(self, backwards: bool) -> bool {
        if backwards { self.older } else { self.newer }
    }
}

#[derive(Clone, Default)]
struct Visible {
    slices: Vec<SliceId>,
    edges: Edges,
    tools: BTreeMap<u64, Rc<tool::Presentation>>,
    tool_revision: Option<u64>,
}

#[derive(Default)]
struct Scrolling {
    revision: Option<u64>,
    edges: Edges,
    deferred: i32,
}

impl Visible {
    fn ids(&self) -> Vec<PageId> {
        self.slices
            .iter()
            .flat_map(|s| [s.metadata, s.body])
            .collect()
    }

    fn edge(&self, backwards: bool) -> Option<SliceId> {
        if backwards {
            self.slices.first()
        } else {
            self.slices.last()
        }
        .copied()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Size {
    width: u16,
    height: u16,
}

pub(crate) struct Controller {
    scope: HistoryScope,
    epoch: u64,
    revision: (u64, usize, u64),
    size: Size,
    candidate: Option<HistoryPages>,
    cache: Option<HistoryPages>,
    visible: Visible,
    scrolling: BTreeMap<WindowId, Scrolling>,
    projected: Option<(u64, Edges)>,
    direction: Option<bool>,
    intent: Option<Intent>,
    task: Option<JoinHandle<()>>,
    cancel: CancellationToken,
    loading: bool,
    memory: bool,
    follow: bool,
    unseen: bool,
    error: Option<String>,
}

impl Drop for Controller {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(task) = self.task.take() {
            task.abort();
        }
        if let Some(cache) = &mut self.cache {
            cache.retire();
        }
    }
}

/// 每个共享会话 Buffer 一份缓存；窗口通过原 Buffer 身份引用。
#[derive(Default)]
pub(crate) struct Directory {
    entries: BTreeMap<BufferId, Controller>,
    details: BTreeMap<BufferId, detail::Entry>,
    retiring: Vec<JoinHandle<()>>,
    epoch: u64,
}

fn scope(
    ui: &Ui,
    buffer: BufferId,
) -> Option<(HistoryScope, (u64, usize, u64))> {
    let content = &ui.desktop.buffer(buffer)?.content;
    if content.kind != crate::BufferKind::Conversation {
        return None;
    }
    let agent = ui.snapshot.agents.get(&content.agent?)?;
    let session = ui.snapshot.sessions.get(&agent.session)?;
    Some((
        HistoryScope {
            project: session.recovery.project.id.clone(),
            session: agent.session,
        },
        (
            session.context_revision,
            session.messages.len(),
            ui.snapshot.approval.revision,
        ),
    ))
}

fn small_memory(ui: &Ui, source: &HistoryScope) -> bool {
    let Some(session) = ui.snapshot.sessions.get(&source.session) else {
        return false;
    };
    source.project.is_empty()
        && session.messages.len() <= 16
        && session.messages.iter().all(|message| {
            message.calls.is_empty()
                && message.blocks.is_empty()
                && message.content.len() <= 4096
                && message.role.len() <= 32
                && message.call_id.as_ref().is_none_or(|id| id.len() <= 256)
        })
}

/// 来源切换立即清理旧展示；窗口和 Agent 退休取消其后台任务。
pub(crate) fn reconcile(ui: &mut Ui) {
    let plans: BTreeMap<_, _> = ui
        .desktop
        .windows()
        .filter_map(|window| {
            scope(ui, window.buffer).map(|plan| (window.buffer, plan))
        })
        .collect();
    let stale: Vec<_> = ui
        .history_pages
        .entries
        .iter()
        .filter(|(buffer, controller)| {
            plans.get(*buffer).is_none_or(|(source, revision)| {
                *source != controller.scope
                    || revision.2 != controller.revision.2
            })
        })
        .map(|(buffer, _)| *buffer)
        .collect();
    for buffer in stale {
        if let Some(mut controller) = ui.history_pages.entries.remove(&buffer) {
            controller.cancel.cancel();
            if let Some(task) = controller.task.take() {
                ui.history_pages.retiring.push(task);
            }
            if let Some(cache) = &mut controller.cache {
                cache.retire();
            }
        }
        invalidate(ui, buffer, true);
    }
    ui.history_pages.retiring.retain(|task| !task.is_finished());
    let mut sizes = BTreeMap::<BufferId, Size>::new();
    for placement in ui.desktop.arrange(ui.last_area) {
        let Some(window) = ui.desktop.window(placement.window) else {
            continue;
        };
        let rect = window.content_rect(placement.area);
        if rect.width == 0 || rect.height == 0 {
            continue;
        }
        let size = sizes.entry(window.buffer).or_insert(Size {
            width: 0,
            height: 0,
        });
        size.width = size.width.max(rect.width);
        size.height = size.height.max(rect.height);
    }
    let bindings = ui
        .desktop
        .windows()
        .map(|window| (window.id, window.buffer))
        .collect::<BTreeMap<_, _>>();
    for (buffer, (source, revision)) in plans {
        if let Some(controller) = ui.history_pages.entries.get_mut(&buffer) {
            controller
                .scrolling
                .retain(|window, _| bindings.get(window) == Some(&buffer));
            let size = sizes.get(&buffer).copied().unwrap_or(controller.size);
            let revised = controller.revision != revision;
            if controller.revision.1 < revision.1 {
                controller.unseen = true;
            }
            if !controller.memory && controller.intent.is_none() {
                if controller.follow && (revised || controller.size != size) {
                    controller.intent = Some(Intent::Refresh);
                } else if revised && !controller.visible.slices.is_empty() {
                    controller.intent = Some(Intent::Recheck);
                }
            }
            controller.size = size;
            controller.revision = revision;
            continue;
        }
        let memory = small_memory(ui, &source);
        ui.history_pages.epoch = ui
            .history_pages
            .epoch
            .checked_add(1)
            .expect("历史展示代次已耗尽");
        let available = !source.project.is_empty();
        let controller = Controller {
            scope: source,
            epoch: ui.history_pages.epoch,
            revision,
            size: sizes.get(&buffer).copied().unwrap_or(Size {
                width: 80,
                height: 24,
            }),
            candidate: None,
            cache: None,
            visible: Visible::default(),
            scrolling: BTreeMap::new(),
            projected: None,
            direction: None,
            task: None,
            intent: available.then_some(Intent::Tail),
            cancel: CancellationToken::new(),
            loading: available,
            memory,
            follow: true,
            unseen: false,
            error: (!available && !memory).then(|| {
                "内存历史超过小型活动会话额度，等待有界来源存储".into()
            }),
        };
        ui.history_pages.entries.insert(buffer, controller);
        if memory {
            ui.message = "内存模式：显示当前小型活动会话".into();
        }
        if let Some(agent) = (!memory)
            .then(|| {
                ui.desktop
                    .buffer(buffer)
                    .and_then(|b| b.content.agent)
                    .and_then(|id| ui.snapshot.agents.get(&id))
            })
            .flatten()
        {
            ui.history_lines.borrow_mut().remove(&agent.session);
        }
        invalidate(ui, buffer, true);
    }
    detail::reconcile(ui);
}

pub(crate) fn uses_paged_projection(ui: &Ui, buffer: BufferId) -> bool {
    ui.history_pages
        .entries
        .get(&buffer)
        .is_some_and(|controller| !controller.memory)
}

/// 准备期间保留旧正文，等待完成通知再重新投影当前 Buffer。
pub(crate) fn pending(ui: &Ui, buffer: BufferId) -> bool {
    ui.history_pages
        .entries
        .get(&buffer)
        .is_some_and(|controller| {
            !controller.memory
                && controller.loading
                && !controller.visible.slices.is_empty()
        })
}

pub(crate) fn schedule(
    app: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<Ui>>,
    changes: &tokio::sync::watch::Sender<u64>,
) {
    reconcile(&mut state.borrow_mut());
    let plans: Vec<_> = {
        let mut ui = state.borrow_mut();
        ui.history_pages
            .entries
            .iter_mut()
            .filter_map(|(buffer, c)| {
                if c.task.as_ref().is_some_and(|task| !task.is_finished()) {
                    return None;
                }
                let intent = c.intent.take()?;
                c.loading = true;
                Some((*buffer, c.epoch, intent, c.cancel.clone()))
            })
            .collect()
    };
    for (buffer, epoch, intent, cancel) in plans {
        let task = loading::spawn(
            app.clone(),
            root.clone(),
            state.clone(),
            changes.clone(),
            buffer,
            epoch,
            intent,
            cancel,
        );
        if let Some(c) =
            state.borrow_mut().history_pages.entries.get_mut(&buffer)
        {
            c.task = Some(task);
        }
    }
}

pub(crate) fn invalidate(ui: &mut Ui, buffer: BufferId, secret: bool) {
    ui.projection_cache.remove(&buffer);
    if !secret {
        // Keep the last painted frame until the replacement layout is ready.
        return;
    }
    ui.wrap_cache
        .borrow_mut()
        .retain(|(id, _, _), _| *id != buffer);
    ui.block_layouts
        .borrow_mut()
        .retain(|(id, _), _| *id != buffer);
    let windows: Vec<_> = ui
        .desktop
        .windows()
        .filter(|window| window.buffer == buffer)
        .map(|w| w.id)
        .collect();
    for window in windows {
        ui.document_frames.remove(&window);
        ui.scroll_bounds.remove(&window);
    }
    if let Some(target) = ui.desktop.buffer_mut(buffer) {
        target.content.blocks.clear();
        target.content.lines.clear();
        target.content.items.clear();
        target.content.pages.clear();
        target.revision = target.revision.saturating_add(1);
    }
}

/// UI owner 关闭前取消读取，排空查询 Scope，再释放缓存和代码引用。
pub(crate) async fn drain(state: &Rc<RefCell<Ui>>) {
    let mut directory = std::mem::take(&mut state.borrow_mut().history_pages);
    for mut controller in std::mem::take(&mut directory.entries).into_values() {
        controller.cancel.cancel();
        if let Some(task) = controller.task.take() {
            directory.retiring.push(task);
        }
        if let Some(cache) = &mut controller.cache {
            cache.retire();
        }
    }
    for task in directory.retiring {
        let _ = task.await;
    }
}

impl Controller {
    fn read_cache(
        &mut self,
        fresh: bool,
    ) -> Result<&mut HistoryPages, crate::history_pages::Error> {
        let cache = if fresh {
            &mut self.candidate
        } else {
            &mut self.cache
        };
        cache
            .as_mut()
            .ok_or(crate::history_pages::Error::MissingPage)
    }
}
