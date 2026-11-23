//! 候选专属UI投影。只在初始化时复制，不进入按键/绘制热路径
use crate::{Ui, framework::BufferId};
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

pub(super) struct Draft {
    pub publication: Publication,
    pub state: Rc<RefCell<Ui>>,
    baseline: Topology,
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
        windows: ui.desktop.windows().cloned().collect(),
        tabs: ui.desktop.tabs().cloned().collect(),
    }
}
impl Draft {
    pub fn create(
        live: &Rc<RefCell<Ui>>,
        publication: Publication,
        changes: tokio::sync::watch::Sender<u64>,
        resource: &composition_core::PublicationResource,
    ) -> Result<Rc<Self>> {
        let ui = live.borrow();
        // 候选不持业务Snapshot；只能访问获授的扩展Buffer和自己的附属能力。
        let mut staged = Ui::empty(next_agent::Snapshot::default());
        staged.desktop = ui.desktop.clone();
        staged.appearance = ui.appearance.clone();
        staged.action_directory = ui.action_directory.clone();
        staged.keymap_directory = Rc::new(RefCell::new(ui.keymap_directory.borrow().clone()));
        staged.keymaps = ui.keymaps.clone();
        staged.commands = ui.commands.clone();
        staged.saved_views = ui.saved_views.clone();
        staged.completion_views = ui.completion_views.clone();
        let draft = Rc::new(Self {
            publication: publication.clone(),
            state: Rc::new(RefCell::new(staged)),
            baseline: topology(&ui),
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
        }
    }
    fn validate(&self, live: &Ui) -> composition_core::Result<()> {
        if topology(live) != self.baseline
            || live.keymap_directory.borrow().generation != self.keymap_generation
        {
            return Err(composition_core::Error::TargetChanged);
        }
        for (id, expected) in self.buffers.borrow().iter() {
            let actual = live.desktop.buffer(*id).map(|buffer| ExpectedBuffer {
                revision: buffer.revision,
                owner: buffer.content.provider,
            });
            if actual != *expected {
                if actual.map(|entry| entry.owner) != expected.map(|entry| entry.owner) {
                    return Err(composition_core::Error::TargetChanged);
                }
                let expected = expected.map_or(0, |entry| entry.revision);
                let actual = actual.map_or(0, |entry| entry.revision);
                return Err(composition_core::Error::RevisionConflict { expected, actual });
            }
        }
        Ok(())
    }
    fn import(&self, live: &mut Ui) {
        let mut staged = self.state.borrow_mut();
        let ids = self.buffers.borrow().keys().copied().collect::<Vec<_>>();
        live.desktop.adopt_candidate(&mut staged.desktop, &ids);
        // 只导入候选绑定贡献；用户配置、业务状态和持久编辑历史仍由原权威持有。
        for key in self.keys.borrow().iter() {
            if let Some(entry) = staged.keymap_directory.borrow().local.get(key) {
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
        live.saved_views = staged.saved_views.clone();
        live.completion_views = staged.completion_views.clone();
        live.commands_dirty = true;
        live.reconcile_input();
        // 发布后句柄改用live，立即释放候选复制的历史正文和布局，不延长缓存寿命。
        *staged = Ui::empty(next_agent::Snapshot::default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn late_attach_uses_initial_revision_and_import_releases_copied_buffers() {
        let live = Rc::new(RefCell::new(Ui::empty(Default::default())));
        let id = live
            .borrow_mut()
            .desktop
            .create_buffer("extension", crate::workspace::AppBuffer::extension());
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
