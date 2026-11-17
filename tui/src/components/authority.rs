//! Desktop子能力绑定代码所有者和内容所有者，清理不能冒用新提供者
use crate::Ui;
use composition_compat::{Error, GuestContext, Result};
use composition_core::{ActivationOwner, CallLease};
use std::{cell::RefCell, rc::Rc};
#[derive(Clone)]
pub(super) struct Authority {
    pub state: Rc<RefCell<Ui>>,
    pub code: ActivationOwner,
    pub owner: ActivationOwner,
    pub changes: tokio::sync::watch::Sender<u64>,
    pub valid: Rc<dyn Fn() -> bool>,
}
impl Authority {
    pub async fn pin(&self, caller: &GuestContext) -> Result<Option<CallLease>> {
        let pin = if caller.is_cleanup() && caller.identity() == self.owner.identity() {
            None
        } else {
            Some(self.owner.pin_live().await?)
        };
        if !(self.valid)() {
            return Err(Error::Core(composition_core::Error::StaleActivation));
        }
        Ok(pin)
    }
    pub fn touch(&self) {
        super::desktop::touch(&self.changes);
    }
}
