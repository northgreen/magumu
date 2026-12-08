//! 群导航的受管入口，与Desktop共享状态和刷新源。
use crate::Ui;
use composition_compat::component_interface;
use magumu_session_api::{Id, Result};
use std::{cell::RefCell, rc::Rc};

/// 可信应用使用的群列表、创建与导航能力。
pub struct GroupControl {
    pub(super) state: Rc<RefCell<Ui>>,
    pub(super) changes: tokio::sync::watch::Sender<u64>,
}
#[component_interface(namespace = "ui", name = "group_control", version = 1)]
impl GroupControl {
    /// 打开群列表，重名项保留独立身份。
    pub fn list(&self) -> composition_compat::Result<Result<()>> {
        let result = self.state.borrow_mut().group_list(None);
        super::desktop::touch(&self.changes);
        Ok(result)
    }
    /// 打开原生群创建表单。
    pub fn create(&self) -> composition_compat::Result<Result<()>> {
        let result = self.state.borrow_mut().group_create();
        super::desktop::touch(&self.changes);
        Ok(result)
    }
    /// 按稳定群身份打开独立窗口。
    pub fn open(&self, group: Id) -> composition_compat::Result<Result<()>> {
        let result = self.state.borrow_mut().group_open(group);
        super::desktop::touch(&self.changes);
        Ok(result)
    }
    /// 唯一名称直接打开，重名时展示可选择列表。
    pub fn open_named(
        &self,
        name: String,
    ) -> composition_compat::Result<Result<()>> {
        let result = self.state.borrow_mut().group_named(&name);
        super::desktop::touch(&self.changes);
        Ok(result)
    }
}
