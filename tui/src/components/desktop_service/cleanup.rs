//! 每次附着的回执只回收原所有者资源；未发布资源永远在候选草稿中清理
use super::{Binding, DesktopService, foreign, touch};
use crate::Ui;
use composition_compat::{Effect, GuestContext, LocalExecutor, Result, Value};

#[derive(Clone)]
pub(super) struct AttachmentCleanup {
    pub(super) service: DesktopService,
    pub(super) key: String,
    pub(super) binding: Binding,
}
impl AttachmentCleanup {
    fn effect(self) -> Effect {
        Effect::new(
            Value::Null,
            Box::new(move |_| Box::pin(async move { self.release() })),
        )
    }
    pub(super) fn release(self) -> Result<()> {
        let windows = std::mem::take(&mut *self.binding.temporary.borrow_mut());
        let mut ui = self.binding.access.borrow_mut();
        for window in windows {
            if ui.desktop.window(window).is_some() {
                ui.close_window(window).map_err(foreign)?;
            }
        }
        self.remove_keymap(&mut ui);
        let identity = self.binding.owner.identity();
        self.service.registry.discard_pending(&self.key, identity);
        let still_bound = self
            .service
            .registry
            .borrow()
            .get(&self.key)
            .is_some_and(|binding| binding.owner.identity() == identity);
        if still_bound
            && let Some(buffer) = ui.desktop.buffer_mut(self.binding.buffer)
        {
            buffer.content.offline = true;
        }
        ui.desktop.release_buffer(self.binding.lease);
        if !self.binding.access.is_staged() {
            touch(&self.service.changes);
        }
        drop(ui);
        self.binding.access.release_owner(identity);
        Ok(())
    }
    fn remove_keymap(&self, ui: &mut Ui) {
        let identity = self.binding.owner.identity();
        let remove = ui
            .keymap_directory
            .borrow()
            .local
            .get(&self.key)
            .is_some_and(|(owner, _)| *owner == identity);
        if remove {
            ui.keymap_directory.borrow_mut().local.remove(&self.key);
            ui.compile_keymaps();
        }
    }
}
pub(super) async fn register_cleanup(
    caller: &GuestContext,
    executor: &LocalExecutor,
    cleanup: AttachmentCleanup,
) -> Result<()> {
    let endpoint = executor.endpoint(move |_, _| {
        let cleanup = cleanup.clone();
        Box::pin(async move { Ok(cleanup.effect()) })
    })?;
    caller.invoke(endpoint, Value::Null).await?;
    Ok(())
}
