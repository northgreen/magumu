//! 窗口能力持有原内容权限和Buffer身份；关闭视图不删除共享内容
use super::authority::Authority;
use crate::framework::*;
use composition_compat::{
    Contract, Error, ExportObject, GuestContext, LocalExecutor, Object, ObjectRef, Result,
    component_interface,
};
use std::{cell::RefCell, rc::Rc};
fn contract() -> Contract {
    WindowService::contract()
}
fn error(error: impl std::fmt::Display) -> Error {
    Error::InvalidOperation(error.to_string())
}
#[derive(serde::Deserialize, composition_compat::ComponentValue)]
#[component_value(name = "ui.window.split", version = 2)]
#[serde(deny_unknown_fields)]
pub struct Split {
    pub axis: Axis,
    pub size: SplitSize,
}
pub struct WindowService {
    authority: Authority,
    window: WindowId,
    expected: BufferId,
    temporary: Rc<RefCell<Vec<WindowId>>>,
    executor: LocalExecutor,
}
impl WindowService {
    async fn pin(&self, caller: &GuestContext) -> Result<Option<composition_core::CallLease>> {
        let lease = self.authority.pin(caller).await?;
        if self
            .authority
            .state
            .borrow()
            .desktop
            .window(self.window)
            .is_none_or(|window| window.buffer != self.expected)
        {
            return Err(Error::Core(composition_core::Error::StaleActivation));
        }
        Ok(lease)
    }
}
#[component_interface(namespace = "ui", name = "window", version = 2)]
impl WindowService {
    pub async fn viewport(&self, caller: GuestContext) -> Result<Viewport> {
        let _lease = self.pin(&caller).await?;
        let state = self.authority.state.borrow();
        Ok(state.desktop.window(self.window).unwrap().viewport.clone())
    }
    pub async fn close(&self, caller: GuestContext) -> Result<()> {
        let _lease = self.pin(&caller).await?;
        self.authority
            .state
            .borrow_mut()
            .close_window(self.window)
            .map_err(error)?;
        self.authority.touch();
        Ok(())
    }
    pub async fn focus(&self, caller: GuestContext) -> Result<()> {
        let _lease = self.pin(&caller).await?;
        if caller.is_cleanup() {
            return Err(error("清理期间不能抢占焦点"));
        }
        self.authority
            .state
            .borrow_mut()
            .focus_window(self.window)
            .map_err(error)?;
        self.authority.touch();
        Ok(())
    }
    pub async fn dock(&self, caller: GuestContext) -> Result<()> {
        let _lease = self.pin(&caller).await?;
        self.authority
            .state
            .borrow_mut()
            .desktop
            .dock(self.window)
            .map_err(error)?;
        self.authority.touch();
        Ok(())
    }
    pub async fn float(&self, caller: GuestContext, placement: FloatPlacement) -> Result<()> {
        let _lease = self.pin(&caller).await?;
        if caller.is_cleanup() {
            return Err(error("清理期间不能创建浮层"));
        }
        self.authority
            .state
            .borrow_mut()
            .desktop
            .set_float(self.window, placement)
            .map_err(error)?;
        self.authority.touch();
        Ok(())
    }
    pub async fn set_viewport(&self, caller: GuestContext, view: Viewport) -> Result<()> {
        let _lease = self.pin(&caller).await?;
        let mut state = self.authority.state.borrow_mut();
        let buffer = state.desktop.buffer(self.expected).unwrap();
        if let Some(pane) = &buffer.content.pane
            && (!pane.editor.text.is_char_boundary(view.cursor)
                || view.cursor > pane.editor.text.len())
        {
            return Err(error("光标不是有效UTF-8边界"));
        }
        *state.desktop.viewport_mut(self.window).map_err(error)? = view;
        if state.desktop.focused() == Some(self.window) {
            state.sync_focus();
        }
        drop(state);
        self.authority.touch();
        Ok(())
    }
    pub async fn split(
        &self,
        caller: GuestContext,
        split: Split,
    ) -> Result<ObjectRef<WindowService>> {
        let _lease = self.pin(&caller).await?;
        if caller.is_cleanup() {
            return Err(error("清理期间不能创建窗口"));
        }
        let new = self
            .authority
            .state
            .borrow_mut()
            .desktop
            .split(self.window, split.axis, split.size)
            .map_err(error)?;
        self.authority.touch();
        ObjectRef::new(export(
            &self.executor,
            self.authority.clone(),
            new,
            self.expected,
            self.temporary.clone(),
        )?)
    }
}
pub(super) fn export(
    executor: &LocalExecutor,
    authority: Authority,
    window: WindowId,
    expected: BufferId,
    temporary: Rc<RefCell<Vec<WindowId>>>,
) -> Result<Object> {
    let code = authority.code.clone();
    Rc::new(WindowService {
        authority,
        window,
        expected,
        temporary,
        executor: executor.clone(),
    })
    .export_owned(executor, code, contract().interface)
}
#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn recursive_window_references_keep_previous_wire_contract() {
        let id = InterfaceId {
            namespace: "ui".into(),
            name: "window".into(),
            major: 1,
        };
        let mut methods = BTreeMap::new();
        for name in ["close", "focus", "dock"] {
            methods.insert(
                name.into(),
                Method {
                    arguments: vec![],
                    output: Shape::Null,
                },
            );
        }
        for name in ["float", "set_viewport"] {
            methods.insert(
                name.into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::Null,
                },
            );
        }
        methods.insert(
            "viewport".into(),
            Method {
                arguments: vec![],
                output: Shape::String,
            },
        );
        methods.insert(
            "split".into(),
            Method {
                arguments: vec![Shape::String],
                output: Shape::Object(id.clone()),
            },
        );
        let mut previous = Contract {
            interface: id,
            types: BTreeMap::new(),
            methods,
        };
        use composition_compat::ComponentValue;
        previous.interface.major = 2;
        previous.methods.get_mut("float").unwrap().arguments =
            vec![FloatPlacement::shape(&mut previous.types)];
        previous.methods.get_mut("set_viewport").unwrap().arguments =
            vec![Viewport::shape(&mut previous.types)];
        previous.methods.get_mut("viewport").unwrap().output = Viewport::shape(&mut previous.types);
        previous.methods.get_mut("split").unwrap().arguments =
            vec![Split::shape(&mut previous.types)];
        previous.methods.get_mut("split").unwrap().output =
            Shape::Object(previous.interface.clone());
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
