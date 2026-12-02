//! 窗口能力持有原内容权限和Buffer身份；关闭视图不删除共享内容
use super::authority::Authority;
use crate::framework::*;
use composition_compat::{
    Contract, Error, ExportObject, GuestContext, LocalExecutor, Object,
    ObjectRef, Result, component_interface,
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
/// 分割请求；尺寸单位和方向由框架统一解释
pub struct Split {
    /// 左右或上下排列
    pub axis: Axis,
    /// 主轴的百分比或固定单元格策略
    pub size: SplitSize,
}
/// 固定Window/Buffer绑定的窗口能力；重绑后旧句柄返回StaleActivation
pub struct WindowService {
    authority: Authority,
    window: WindowId,
    expected: BufferId,
    temporary: Rc<RefCell<Vec<WindowId>>>,
    executor: LocalExecutor,
}
impl WindowService {
    async fn pin(
        &self,
        caller: &GuestContext,
    ) -> Result<Option<composition_core::CallLease>> {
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
#[component_interface(namespace = "ui", name = "window", version = 3)]
impl WindowService {
    /// 读取当前窗口的视觉选项，不读取其他窗口或修改焦点。
    pub async fn options(&self, caller: GuestContext) -> Result<WindowOptions> {
        let _lease = self.pin(&caller).await?;
        Ok(self
            .authority
            .state
            .borrow()
            .desktop
            .window(self.window)
            .unwrap()
            .options)
    }
    /// 原子替换视觉选项；清理期间拒绝改画面，权限和内容owner检查不变。
    pub async fn set_options(
        &self,
        caller: GuestContext,
        options: WindowOptions,
    ) -> Result<()> {
        let _lease = self.pin(&caller).await?;
        if caller.is_cleanup() {
            return Err(error("清理期间不能修改窗口装饰"));
        }
        self.authority
            .state
            .borrow_mut()
            .desktop
            .set_window_options(self.window, options)
            .map_err(error)?;
        self.authority.touch();
        Ok(())
    }
    /// pin原owner并复核绑定后读取本窗口视口
    pub async fn viewport(&self, caller: GuestContext) -> Result<Viewport> {
        let _lease = self.pin(&caller).await?;
        let state = self.authority.state.borrow();
        Ok(state.desktop.window(self.window).unwrap().viewport.clone())
    }
    /// 关闭视图与锚定子浮窗，恢复合法焦点，保留共享Buffer
    pub async fn close(&self, caller: GuestContext) -> Result<()> {
        let _lease = self.pin(&caller).await?;
        self.authority
            .state
            .borrow_mut()
            .close_window(self.window)
            .map_err(error)?;
        if !self.authority.state.is_staged() {
            crate::embedded_terminal::reconcile_closed(
                self.authority.state.raw(),
            )
            .await
            .map_err(error)?;
        }
        self.authority.touch();
        Ok(())
    }
    /// 聚焦原视图；清理期间禁止抢焦点，模态/活动页错误转InvalidOperation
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
    /// 将原浮窗转回平铺，保留Window身份与独立视口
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
    /// 原子验证锚点后转换/移动浮窗；清理期间拒绝创建浮层
    pub async fn float(
        &self,
        caller: GuestContext,
        placement: FloatPlacement,
    ) -> Result<()> {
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
    /// 更新独立视口；编辑光标须为合法UTF-8字节边界，否则InvalidOperation
    pub async fn set_viewport(
        &self,
        caller: GuestContext,
        view: Viewport,
    ) -> Result<()> {
        let _lease = self.pin(&caller).await?;
        let mut state = self.authority.state.borrow_mut();
        let buffer = state.desktop.buffer(self.expected).unwrap();
        if let Some(pane) = &buffer.content.pane
            && (!pane.editor.text.is_char_boundary(view.cursor)
                || view.cursor > pane.editor.text.len())
        {
            return Err(error("光标不是有效UTF-8边界"));
        }
        state.finish_scroll(self.window);
        *state.desktop.viewport_mut(self.window).map_err(error)? = view;
        if state.desktop.focused() == Some(self.window) {
            state.sync_focus();
        }
        drop(state);
        self.authority.touch();
        Ok(())
    }
    /// 平铺分割并返回同Buffer的新窗口能力；清理期间拒绝创建窗口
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
    fn window_v3_adds_options_and_preserves_existing_method_shapes() {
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
        previous.interface.major = 3;
        previous.methods.get_mut("float").unwrap().arguments =
            vec![FloatPlacement::shape(&mut previous.types)];
        previous.methods.get_mut("set_viewport").unwrap().arguments =
            vec![Viewport::shape(&mut previous.types)];
        previous.methods.get_mut("viewport").unwrap().output =
            Viewport::shape(&mut previous.types);
        previous.methods.get_mut("split").unwrap().arguments =
            vec![Split::shape(&mut previous.types)];
        previous.methods.get_mut("split").unwrap().output =
            Shape::Object(previous.interface.clone());
        let options = WindowOptions::shape(&mut previous.types);
        previous.methods.insert(
            "options".into(),
            Method {
                arguments: vec![],
                output: options.clone(),
            },
        );
        previous.methods.insert(
            "set_options".into(),
            Method {
                arguments: vec![options],
                output: Shape::Null,
            },
        );
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
