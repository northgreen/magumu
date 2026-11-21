//! Buffer能力的方法边界。每次调用先核对原内容所有者和绑定，再做一次明确操作
use super::{authority::Authority, document::Document};
use crate::framework::*;
use composition_compat::{
    Contract, Effect, Error, GuestContext, InterfaceId, LocalExecutor, Method, Object, Result,
    Shape, Value as Wire,
};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
fn id(name: &str) -> InterfaceId {
    InterfaceId {
        namespace: "ui".into(),
        name: name.into(),
        major: 1,
    }
}
fn revision_shape() -> Shape {
    Shape::Integer {
        signed: false,
        bits: 64,
    }
}
pub(super) fn contract() -> Contract {
    let methods = [
        ("surface", vec![], Shape::Object(id("surface"))),
        ("keymap", vec![Shape::String], Shape::Null),
        ("text", vec![], Shape::String),
        (
            "edit",
            vec![revision_shape(), Shape::String],
            revision_shape(),
        ),
        ("window", vec![Shape::Bool], Shape::Object(id("window"))),
        (
            "document",
            vec![revision_shape(), Shape::String],
            revision_shape(),
        ),
        (
            "update",
            vec![revision_shape(), Shape::String],
            revision_shape(),
        ),
        ("revision", vec![], revision_shape()),
        ("open", vec![Shape::Bool], revision_shape()),
    ];
    Contract {
        interface: id("buffer"),
        types: BTreeMap::new(),
        methods: methods
            .into_iter()
            .map(|(name, arguments, output)| (name.into(), Method { arguments, output }))
            .collect(),
    }
}
fn foreign(error: impl std::fmt::Display) -> Error {
    Error::Script(error.to_string())
}
/// key用于局部键位，id用于内容身份；Authority同时约束Desktop代码和内容提供者
#[derive(Clone)]
pub(super) struct BoundBuffer {
    pub authority: Authority,
    pub key: String,
    pub id: BufferId,
    pub registry: super::desktop_service::Registry,
}
impl BoundBuffer {
    pub fn export(&self, executor: &LocalExecutor) -> Result<Object> {
        let binding = self.clone();
        let local = executor.clone();
        Object::export_owner(
            executor,
            self.authority.code.clone(),
            contract(),
            move |caller, method, args| {
                let binding = binding.clone();
                let executor = local.clone();
                Box::pin(async move { binding.dispatch(&executor, caller, method, args).await })
            },
        )
    }
    async fn dispatch(
        &self,
        executor: &LocalExecutor,
        caller: GuestContext,
        method: String,
        mut args: Vec<Wire>,
    ) -> Result<Effect> {
        let _lease = self.authority.pin(&caller).await?;
        let value = match method.as_str() {
            "window" => self.window_object(executor, &caller, boolean(args.remove(0)))?,
            "surface" => self.surface(executor, &caller)?,
            "keymap" => self.bind_keymap(string(args.remove(0)))?,
            "text" => Wire::String(self.text()?),
            "edit" => self.edit(unsigned(args.remove(0)), string(args.remove(0)))?,
            "revision" => Wire::Unsigned(self.revision()?),
            "update" | "document" => self.update(
                unsigned(args.remove(0)),
                string(args.remove(0)),
                method == "document",
            )?,
            "open" => {
                if caller.is_cleanup() {
                    return Err(foreign("退役清理期间不能创建窗口"));
                }
                let window = self.open_window(boolean(args.remove(0)))?;
                Wire::Unsigned(window.0)
            }
            _ => return Err(Error::UnknownMethod(method)),
        };
        Ok(Effect::read(value))
    }
    fn text(&self) -> Result<String> {
        let ui = self.authority.state.borrow();
        let buffer = ui
            .desktop
            .buffer(self.id)
            .ok_or_else(|| foreign("Buffer已删除"))?;
        Ok(buffer.content.text())
    }
    fn revision(&self) -> Result<u64> {
        let ui = self.authority.state.borrow();
        Ok(ui
            .desktop
            .buffer(self.id)
            .ok_or_else(|| foreign("Buffer已删除"))?
            .revision)
    }
    fn bind_keymap(&self, input: String) -> Result<Wire> {
        let mut ui = self.authority.state.borrow_mut();
        super::keymap::bind_buffer(&mut ui, &self.key, &input, self.authority.owner.identity())
            .map_err(foreign)?;
        self.authority.touch();
        Ok(Wire::Null)
    }
    fn edit(&self, expected: u64, text: String) -> Result<Wire> {
        if text.len() > 2_097_152 {
            return Err(foreign("编辑内容超过2MiB"));
        }
        let mut ui = self.authority.state.borrow_mut();
        let actual = ui
            .desktop
            .buffer(self.id)
            .ok_or_else(|| foreign("Buffer已删除"))?
            .revision;
        if actual != expected {
            return Err(Error::RevisionConflict { expected, actual });
        }
        let revision = ui.replace_editor_text(self.id, text).map_err(foreign)?;
        self.authority.touch();
        Ok(Wire::Unsigned(revision))
    }
    fn update(&self, expected: u64, text: String, structured: bool) -> Result<Wire> {
        let document = parse_document(&text, structured)?;
        let mut ui = self.authority.state.borrow_mut();
        let target = ui
            .desktop
            .buffer_mut(self.id)
            .ok_or_else(|| foreign("Buffer已删除"))?;
        if target.revision != expected {
            return Err(foreign(format!(
                "Buffer revision冲突：expected {expected}, actual {}",
                target.revision
            )));
        }
        target.content.blocks = document.blocks;
        target.content.scene = None;
        target.content.lines = document.lines;
        target.content.items = document.items;
        target.content.pages = document.pages;
        target.revision = target
            .revision
            .checked_add(1)
            .ok_or_else(|| foreign("Buffer revision耗尽"))?;
        self.authority.touch();
        Ok(Wire::Unsigned(target.revision))
    }
    /// 用户平铺视图保留；只把本次绑定创建的临时浮窗交给绑定清理回执
    fn open_window(&self, floating: bool) -> Result<WindowId> {
        let mut ui = self.authority.state.borrow_mut();
        let tab = ui
            .desktop
            .active_tab()
            .ok_or_else(|| foreign("没有活动Tab"))?;
        let window = if floating {
            ui.desktop
                .open_float(tab, self.id, FloatPlacement::default(), true)
        } else {
            ui.desktop.add_tiled(tab, self.id, true)
        }
        .map_err(foreign)?;
        if floating {
            self.temporary_windows().borrow_mut().push(window);
        }
        self.authority.touch();
        Ok(window)
    }
    fn window_object(
        &self,
        executor: &LocalExecutor,
        caller: &GuestContext,
        floating: bool,
    ) -> Result<Wire> {
        if caller.is_cleanup() {
            return Err(foreign("清理期间不能创建窗口"));
        }
        let window = self.open_window(floating)?;
        let object = super::window::export(
            executor,
            self.authority.clone(),
            window,
            self.id,
            self.temporary_windows(),
        )?;
        Ok(Wire::Object(object))
    }
    fn surface(&self, executor: &LocalExecutor, caller: &GuestContext) -> Result<Wire> {
        if caller.is_cleanup() {
            return Err(foreign("清理期间不能创建Surface"));
        }
        Ok(Wire::Object(super::surface::export(
            executor,
            self.authority.clone(),
            self.id,
        )?))
    }
    fn temporary_windows(&self) -> Rc<RefCell<Vec<WindowId>>> {
        super::desktop_service::temporary_windows(&self.registry, &self.key)
    }
}
fn parse_document(text: &str, structured: bool) -> Result<super::document::NativeDocument> {
    if text.len() > 8_388_608 {
        return Err(foreign("Buffer内容超过8MiB"));
    }
    let document = if structured {
        serde_json::from_str::<Document>(text).map_err(foreign)?
    } else {
        if text.len() > 2_097_152 || text.lines().take(65_537).count() > 65_536 {
            return Err(foreign("文本超过2MiB或65536行，请分页"));
        }
        Document::text(text)
    };
    document.native().map_err(foreign)
}
// Object已按契约检查参数；这些解构不做第二套类型转换或静默默认
fn string(value: Wire) -> String {
    let Wire::String(value) = value else {
        unreachable!("已校验的String参数")
    };
    value
}
fn unsigned(value: Wire) -> u64 {
    let Wire::Unsigned(value) = value else {
        unreachable!("已校验的u64参数")
    };
    value
}
fn boolean(value: Wire) -> bool {
    let Wire::Bool(value) = value else {
        unreachable!("已校验的bool参数")
    };
    value
}
