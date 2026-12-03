//! 候选专属UI投影。只在初始化时复制，不进入按键/绘制热路径
use crate::{
    Ui,
    commands::Completion,
    framework::{BufferId, Viewport, WindowId},
};
use composition_compat::Result;
use composition_core::{BindingId, Publication};
use std::{
    cell::{Ref, RefCell, RefMut},
    collections::BTreeMap,
    rc::Rc,
};

/// 句柄发布前读写候选，发布后自动回到唯一权威Ui；不迁移业务快照和历史。
#[derive(Clone)]
pub(super) struct Access {
    live: Rc<RefCell<Ui>>,
    draft: Option<Rc<Draft>>,
}
impl Access {
    pub fn live(state: Rc<RefCell<Ui>>) -> Self {
        Self {
            live: state,
            draft: None,
        }
    }
    pub fn staged(state: Rc<RefCell<Ui>>, draft: Rc<Draft>) -> Self {
        Self {
            live: state,
            draft: Some(draft),
        }
    }
    /// 每次访问重新检查发布屏障；返回的RefCell借用只能存在于同步段，不能跨await
    pub fn raw(&self) -> &Rc<RefCell<Ui>> {
        match &self.draft {
            Some(draft) if !draft.publication.is_visible() => &draft.state,
            _ => &self.live,
        }
    }
    pub fn is_staged(&self) -> bool {
        self.draft
            .as_ref()
            .is_some_and(|draft| !draft.publication.is_visible())
    }
    pub fn release_owner(&self, owner: BindingId) {
        if let Some(draft) = &self.draft
            && !draft.publication.is_visible()
        {
            draft.release_owner(owner);
        }
    }
    pub fn borrow(&self) -> Ref<'_, Ui> {
        self.raw().borrow()
    }
    pub fn borrow_mut(&self) -> RefMut<'_, Ui> {
        self.raw().borrow_mut()
    }
}

/// 一次Publication的私有桌面候选；基线只捕获一次，不能用后续attach刷新冲突起点
pub(super) struct Draft {
    pub publication: Publication,
    pub state: Rc<RefCell<Ui>>,
    baseline: Topology,
    saved_views: RefCell<BTreeMap<(WindowId, BufferId), Viewport>>,
    completion_views: RefCell<BTreeMap<(WindowId, BufferId), Completion>>,
    window_agents: RefCell<BTreeMap<WindowId, magumu_orchestration::Id>>,
    keymap_generation: u64,
    source_buffers: BTreeMap<BufferId, ExpectedBuffer>,
    buffers: RefCell<BTreeMap<BufferId, Option<ExpectedBuffer>>>,
    keys: RefCell<Vec<String>>,
    owners: RefCell<BTreeMap<BufferId, BindingId>>,
}
/// 只记录几何、视口和身份，不复制正文；Prepare缓存不属于提交冲突条件。
#[derive(PartialEq, Eq)]
struct Topology {
    cursor: u64,
    active: Option<crate::framework::TabId>,
    windows: Vec<crate::framework::Window>,
    tabs: Vec<crate::framework::Tab>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
struct ExpectedBuffer {
    revision: u64,
    owner: Option<BindingId>,
}
fn topology(ui: &Ui) -> Topology {
    Topology {
        cursor: ui.desktop.identity_cursor(),
        active: ui.desktop.active_tab(),
        windows: ui
            .desktop
            .windows()
            .cloned()
            .map(|mut window| {
                // 后台内容视图由各自内容权威合并；它们并非几何冲突。
                window.buffer_views.clear();
                window
            })
            .collect(),
        tabs: ui.desktop.tabs().cloned().collect(),
    }
}
impl Draft {
    /// 捕获拥有型草稿并注册同步check/import参与者；失败前不修改可见Ui
    ///
    /// 仅导入获授扩展Buffer和几何/局部键位，业务Snapshot和持久历史不参与迁移
    pub fn create(
        live: &Rc<RefCell<Ui>>,
        publication: Publication,
        changes: tokio::sync::watch::Sender<u64>,
        resource: &composition_core::PublicationResource,
    ) -> Result<Rc<Self>> {
        let ui = live.borrow();
        // 候选不持业务Snapshot；只能访问获授的扩展Buffer和自己的附属能力。
        let mut staged = Ui::empty(magumu_orchestration::Snapshot::default());
        staged.desktop = ui.desktop.clone();
        staged.appearance = ui.appearance.clone();
        staged.translation = ui.translation.clone();
        staged.locale_revision = ui.locale_revision;
        staged.action_directory = ui.action_directory.clone();
        staged.keymap_directory =
            Rc::new(RefCell::new(ui.keymap_directory.borrow().clone()));
        staged.keymaps = ui.keymaps.clone();
        staged.commands = ui.commands.clone();
        staged.saved_views = ui.saved_views.clone();
        staged.completion_views = ui.completion_views.clone();
        staged.window_agents = ui.window_agents.clone();
        let draft = Rc::new(Self {
            publication: publication.clone(),
            state: Rc::new(RefCell::new(staged)),
            baseline: topology(&ui),
            saved_views: RefCell::new(ui.saved_views.clone()),
            completion_views: RefCell::new(ui.completion_views.clone()),
            window_agents: RefCell::new(ui.window_agents.clone()),
            keymap_generation: ui.keymap_directory.borrow().generation,
            source_buffers: ui
                .desktop
                .buffers()
                .map(|buffer| {
                    (
                        buffer.id,
                        ExpectedBuffer {
                            revision: buffer.revision,
                            owner: buffer.content.provider,
                        },
                    )
                })
                .collect(),
            buffers: RefCell::new(BTreeMap::new()),
            keys: RefCell::new(Vec::new()),
            owners: RefCell::new(BTreeMap::new()),
        });
        drop(ui);
        let checked = Rc::downgrade(&draft);
        let applied = checked.clone();
        let check_live = Rc::downgrade(live);
        let apply_live = check_live.clone();
        publication.stage_local(
            resource,
            move || {
                let draft = checked
                    .upgrade()
                    .ok_or(composition_core::Error::StaleActivation)?;
                let live = check_live
                    .upgrade()
                    .ok_or(composition_core::Error::RuntimeClosed)?;
                draft.validate(&live.borrow())
            },
            move || {
                // validate与导入在同一LocalSet同步段，没有await或用户回调。
                let draft = applied.upgrade().expect("已校验候选UI所有权");
                let live = apply_live.upgrade().expect("已校验Desktop所有权");
                draft.import(&mut live.borrow_mut());
                super::desktop::touch(&changes);
            },
        )?;
        Ok(draft)
    }
    pub fn track(&self, id: BufferId, key: &str, owner: BindingId) {
        self.track_revision(id, key);
        self.owners.borrow_mut().insert(id, owner);
        self.publication.require_live_owner(owner);
    }
    fn track_revision(&self, id: BufferId, key: &str) {
        // 基线来自第一次快照，不能在后续attach时重新读取live并吞掉中途用户编辑。
        self.buffers
            .borrow_mut()
            .entry(id)
            .or_insert_with(|| self.source_buffers.get(&id).copied());
        self.keys.borrow_mut().push(key.into());
    }
    fn release_owner(&self, owner: BindingId) {
        self.owners
            .borrow_mut()
            .retain(|_, candidate| *candidate != owner);
        if self.owners.borrow().is_empty() {
            // 即使外部仍保存旧句柄，退役后也不保留整份失败草稿正文。
            *self.state.borrow_mut() = Ui::empty(Default::default());
            self.saved_views.borrow_mut().clear();
            self.completion_views.borrow_mut().clear();
            self.window_agents.borrow_mut().clear();
        }
    }
    fn validate(&self, live: &Ui) -> composition_core::Result<()> {
        if topology(live) != self.baseline
            || live.keymap_directory.borrow().generation
                != self.keymap_generation
        {
            return Err(composition_core::Error::TargetChanged);
        }
        for (id, expected) in self.buffers.borrow().iter() {
            let actual =
                live.desktop.buffer(*id).map(|buffer| ExpectedBuffer {
                    revision: buffer.revision,
                    owner: buffer.content.provider,
                });
            if actual != *expected {
                if actual.map(|entry| entry.owner)
                    != expected.map(|entry| entry.owner)
                {
                    return Err(composition_core::Error::TargetChanged);
                }
                let expected = expected.map_or(0, |entry| entry.revision);
                let actual = actual.map_or(0, |entry| entry.revision);
                return Err(composition_core::Error::RevisionConflict {
                    expected,
                    actual,
                });
            }
        }
        let staged = self.state.borrow();
        validate_cache_changes(
            &self.saved_views.borrow(),
            &staged.saved_views,
            &live.saved_views,
        )?;
        validate_cache_changes(
            &self.completion_views.borrow(),
            &staged.completion_views,
            &live.completion_views,
        )?;
        validate_cache_changes(
            &self.window_agents.borrow(),
            &staged.window_agents,
            &live.window_agents,
        )?;
        Ok(())
    }
    // 仅在同一LocalSet同步validate成功后调用；这里不能新增await或可重入用户回调，
    // 否则目录切换与窗口/缓存导入之间会出现半发布状态。
    fn import(&self, live: &mut Ui) {
        let mut staged = self.state.borrow_mut();
        let ids = self.buffers.borrow().keys().copied().collect::<Vec<_>>();
        live.desktop.adopt_candidate(&mut staged.desktop, &ids);
        // 只导入候选绑定贡献；用户配置、业务状态和持久编辑历史仍由原权威持有。
        for key in self.keys.borrow().iter() {
            if let Some(entry) = staged.keymap_directory.borrow().local.get(key)
            {
                live.keymap_directory
                    .borrow_mut()
                    .local
                    .insert(key.clone(), entry.clone());
            }
        }
        live.keymaps = staged.keymaps.clone();
        {
            let mut directory = live.keymap_directory.borrow_mut();
            directory.compiled = live.keymaps.clone();
            directory.generation = directory.generation.wrapping_add(1);
        }
        import_cache_changes(
            &self.saved_views.borrow(),
            &staged.saved_views,
            &mut live.saved_views,
        );
        import_cache_changes(
            &self.completion_views.borrow(),
            &staged.completion_views,
            &mut live.completion_views,
        );
        import_cache_changes(
            &self.window_agents.borrow(),
            &staged.window_agents,
            &mut live.window_agents,
        );
        live.window_agents
            .retain(|window, _| live.desktop.window(*window).is_some());
        live.commands_dirty = true;
        live.reconcile_input();
        // 发布后句柄改用live，立即释放候选复制的历史正文和布局，不延长缓存寿命。
        *staged = Ui::empty(magumu_orchestration::Snapshot::default());
        self.saved_views.borrow_mut().clear();
        self.completion_views.borrow_mut().clear();
        self.window_agents.borrow_mut().clear();
    }
}

/// 只校验候选实际改动的键；两侧收敛到同一结果时也可提交。
fn validate_cache_changes<K: Ord, V: PartialEq>(
    baseline: &BTreeMap<K, V>,
    staged: &BTreeMap<K, V>,
    live: &BTreeMap<K, V>,
) -> composition_core::Result<()> {
    for key in baseline.keys().chain(staged.keys()) {
        let before = baseline.get(key);
        let after = staged.get(key);
        if before != after && live.get(key) != before && live.get(key) != after
        {
            return Err(composition_core::Error::TargetChanged);
        }
    }
    Ok(())
}

/// 插入、修改和删除均按基线差量导入，不覆盖候选期间的无关用户缓存。
fn import_cache_changes<K: Ord + Clone, V: PartialEq + Clone>(
    baseline: &BTreeMap<K, V>,
    staged: &BTreeMap<K, V>,
    live: &mut BTreeMap<K, V>,
) {
    for key in baseline.keys().chain(staged.keys()) {
        if baseline.get(key) == staged.get(key) {
            continue;
        }
        match staged.get(key) {
            Some(value) => {
                live.insert(key.clone(), value.clone());
            }
            None => {
                live.remove(key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn staged_terminal_close_import_is_reaped_through_core() {
        use crate::components::{DesktopSession, desktop::InputAction};
        use magumu_orchestration::{
            Application, DemoModel, Journal, Model, Snapshot, Tools,
            start_in_application,
        };
        tokio::task::LocalSet::new()
            .run_until(async {
                tokio::time::timeout(
                    std::time::Duration::from_secs(15),
                    async {
                        let app = Application::new();
                        let client = start_in_application(
                            app.clone(),
                            magumu_orchestration::AgentSettings::demo(),
                            BTreeMap::from([(
                                "demo".into(),
                                Rc::new(DemoModel) as Rc<dyn Model>,
                            )]),
                            Tools::in_application(app.clone()),
                            Journal::memory(),
                            Snapshot::default(),
                        )
                        .unwrap();
                        let desktop = DesktopSession::mount(
                            &client,
                            crate::Bindings::default(),
                        )
                        .await
                        .unwrap();
                        desktop
                            .configure_terminal(
                                crate::embedded_terminal::Settings {
                                    enabled: true,
                                    argv: crate::embedded_terminal::isolated_test_shell(),
                                    ..Default::default()
                                },
                            )
                            .await
                            .unwrap();
                        desktop
                            .dispatch(InputAction::Invoke {
                                action: "ui.terminal.open".into(),
                                args: serde_json::Value::Null,
                            })
                            .await
                            .unwrap();
                        let live = desktop.state();
                        let window = live.borrow().desktop.focused().unwrap();
                        let buffer = live
                            .borrow()
                            .desktop
                            .window(window)
                            .unwrap()
                            .buffer;
                        let pid = live
                            .borrow()
                            .desktop
                            .buffer(buffer)
                            .unwrap()
                            .title
                            .split_whitespace()
                            .last()
                            .unwrap()
                            .parse::<i32>()
                            .unwrap();
                        let draft = pending(&live);
                        draft.state.borrow_mut().close_window(window).unwrap();
                        assert!(live.borrow().desktop.window(window).is_some());
                        // SAFETY: pid is the test child process parsed above;
                        // signal 0 only probes its existence.
                        assert_eq!(unsafe { libc::kill(pid, 0) }, 0);

                        draft.validate(&live.borrow()).unwrap();
                        draft.import(&mut live.borrow_mut());
                        assert!(live.borrow().desktop.window(window).is_none());
                        desktop
                            .dispatch(InputAction::Prepare {
                                width: 120,
                                height: 40,
                            })
                            .await
                            .unwrap();
                        // SAFETY: same test child pid; signal 0 only reports
                        // whether the process still exists.
                        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
                        desktop.close().await.unwrap();
                        client.shutdown().await.unwrap();
                        app.shutdown().await.unwrap();
                    },
                )
                .await
                .unwrap();
            })
            .await;
    }

    fn pending(live: &Rc<RefCell<Ui>>) -> Rc<Draft> {
        let publication = composition_core::View::default()
            .stage_publication(vec![])
            .publication()
            .unwrap();
        let (changes, _) = tokio::sync::watch::channel(0);
        Draft::create(
            live,
            publication,
            changes,
            &composition_core::PublicationResource::default(),
        )
        .unwrap()
    }

    #[test]
    fn round_trip_to_existing_buffer_keeps_live_scroll_and_completion() {
        let mut ui = Ui::empty(Default::default());
        let a = ui.desktop.create_buffer("A", crate::AppBuffer::extension());
        let b = ui.desktop.create_buffer("B", crate::AppBuffer::extension());
        let c = ui
            .desktop
            .create_buffer("candidate", crate::AppBuffer::extension());
        let tab = ui.desktop.create_tab("existing");
        let window = ui.desktop.add_tiled(tab, a, true).unwrap();
        // 在候选前预建全部身份并保存B旧缓存，确保不是只覆盖新键的回归。
        ui.bind_window(window, b).unwrap();
        ui.desktop.viewport_mut(window).unwrap().scroll = 3;
        ui.bind_window(window, a).unwrap();
        ui.completion_views
            .insert((window, b), Completion::default());
        let live = Rc::new(RefCell::new(ui));
        let draft = pending(&live);
        draft.track_revision(c, "candidate");
        draft
            .state
            .borrow_mut()
            .desktop
            .update_buffer(c, |buffer| {
                buffer.query = "published candidate".into();
            })
            .unwrap();
        draft.state.borrow_mut().saved_views.insert(
            (window, c),
            Viewport {
                scroll: 18,
                ..Default::default()
            },
        );
        let mut candidate_completion = Completion::default();
        candidate_completion.selected = 2;
        draft
            .state
            .borrow_mut()
            .completion_views
            .insert((window, c), candidate_completion);
        let cursor = live.borrow().desktop.identity_cursor();

        // 候选挂起时，用户A→已有B→滚动B→A；窗口拓扑恢复基线。
        {
            let mut ui = live.borrow_mut();
            ui.bind_window(window, b).unwrap();
            let view = ui.desktop.viewport_mut(window).unwrap();
            view.scroll = 31;
            view.horizontal = 7;
            view.follow = false;
            ui.completion_views.get_mut(&(window, b)).unwrap().selected = 4;
            ui.bind_window(window, a).unwrap();
        }
        assert!(topology(&live.borrow()) == draft.baseline);
        draft.validate(&live.borrow()).unwrap();
        draft.import(&mut live.borrow_mut());

        let mut ui = live.borrow_mut();
        assert_eq!(ui.desktop.identity_cursor(), cursor);
        assert_eq!(
            ui.desktop.buffer(c).unwrap().content.query,
            "published candidate"
        );
        ui.bind_window(window, b).unwrap();
        let view = &ui.desktop.window(window).unwrap().viewport;
        assert_eq!(view.scroll, 31);
        assert_eq!(view.horizontal, 7);
        assert!(!view.follow);
        assert_eq!(ui.completion_views[&(window, b)].selected, 4);
        assert_eq!(ui.saved_views[&(window, c)].scroll, 18);
        assert_eq!(ui.completion_views[&(window, c)].selected, 2);
        assert!(draft.saved_views.borrow().is_empty());
        assert!(draft.completion_views.borrow().is_empty());
    }

    #[test]
    fn cache_delta_imports_candidate_insert_update_delete_and_preserves_live_changes()
     {
        let baseline = BTreeMap::from([(1, 10), (2, 20), (3, 30), (4, 40)]);
        let staged = BTreeMap::from([(1, 11), (3, 30), (4, 40), (5, 50)]);
        let mut live = BTreeMap::from([(1, 10), (2, 20), (3, 31), (6, 60)]);

        validate_cache_changes(&baseline, &staged, &live).unwrap();
        import_cache_changes(&baseline, &staged, &mut live);

        assert_eq!(live, BTreeMap::from([(1, 11), (3, 31), (5, 50), (6, 60)]));
    }

    #[test]
    fn same_cache_entry_conflict_rejects_before_candidate_buffer_import() {
        for completion_conflict in [false, true] {
            let mut ui = Ui::empty(Default::default());
            let buffer = ui
                .desktop
                .create_buffer("original", crate::AppBuffer::extension());
            let tab = ui.desktop.create_tab("existing");
            let window = ui.desktop.add_tiled(tab, buffer, true).unwrap();
            let key = (window, buffer);
            ui.saved_views.insert(key, Viewport::default());
            ui.completion_views.insert(key, Completion::default());
            let live = Rc::new(RefCell::new(ui));
            let draft = pending(&live);
            draft.track_revision(buffer, "candidate");
            draft
                .state
                .borrow_mut()
                .desktop
                .update_buffer(buffer, |buffer| {
                    buffer.query = "unpublished".into();
                })
                .unwrap();
            if completion_conflict {
                draft
                    .state
                    .borrow_mut()
                    .completion_views
                    .get_mut(&key)
                    .unwrap()
                    .selected = 1;
                live.borrow_mut()
                    .completion_views
                    .get_mut(&key)
                    .unwrap()
                    .selected = 2;
            } else {
                draft
                    .state
                    .borrow_mut()
                    .saved_views
                    .get_mut(&key)
                    .unwrap()
                    .scroll = 1;
                live.borrow_mut().saved_views.get_mut(&key).unwrap().scroll = 2;
            }

            assert_eq!(
                draft.validate(&live.borrow()),
                Err(composition_core::Error::TargetChanged)
            );
            assert_eq!(
                live.borrow().desktop.buffer(buffer).unwrap().title,
                "original"
            );
            assert!(
                live.borrow()
                    .desktop
                    .buffer(buffer)
                    .unwrap()
                    .content
                    .query
                    .is_empty()
            );
            assert_eq!(
                live.borrow().desktop.buffer(buffer).unwrap().revision,
                0
            );
        }
    }

    #[test]
    fn late_attach_uses_initial_revision_and_import_releases_copied_buffers() {
        let live = Rc::new(RefCell::new(Ui::empty(Default::default())));
        let id = live.borrow_mut().desktop.create_buffer(
            "extension",
            crate::workspace::AppBuffer::extension(),
        );
        let publication = composition_core::View::default()
            .stage_publication(vec![])
            .publication()
            .unwrap();
        let (changes, _) = tokio::sync::watch::channel(0);
        let draft = Draft::create(
            &live,
            publication,
            changes,
            &composition_core::PublicationResource::default(),
        )
        .unwrap();
        live.borrow_mut().desktop.update_buffer(id, |_| {}).unwrap();
        draft.track_revision(id, "late");
        assert_eq!(
            draft.validate(&live.borrow()),
            Err(composition_core::Error::RevisionConflict {
                expected: 0,
                actual: 1,
            })
        );
        drop(draft);
        let publication = composition_core::View::default()
            .stage_publication(vec![])
            .publication()
            .unwrap();
        let (changes, _) = tokio::sync::watch::channel(0);
        let draft = Draft::create(
            &live,
            publication,
            changes,
            &composition_core::PublicationResource::default(),
        )
        .unwrap();
        draft.track_revision(id, "late");
        draft.validate(&live.borrow()).unwrap();
        draft.import(&mut live.borrow_mut());
        assert_eq!(draft.state.borrow().desktop.buffers().count(), 0);
    }
}
