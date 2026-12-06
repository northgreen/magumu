//! Buffer能力的方法边界。每次调用先核对原内容所有者和绑定，再做一次明确操作
use super::{
    authority::Authority,
    document::{Document, DocumentExt},
};
use crate::framework::*;
use composition_compat::{
    Contract, Error, ExportObject, GuestContext, LocalExecutor, Object,
    ObjectRef, Result, component_interface,
};
#[cfg(test)]
use composition_compat::{InterfaceId, Method, Shape};
#[cfg(test)]
use std::collections::BTreeMap;
use std::{cell::RefCell, rc::Rc};
#[cfg(test)]
fn id(name: &str) -> InterfaceId {
    InterfaceId {
        namespace: "ui".into(),
        name: name.into(),
        major: 1,
    }
}
#[cfg(test)]
fn revision_shape() -> Shape {
    Shape::Integer {
        signed: false,
        bits: 64,
    }
}
pub(super) fn contract() -> Contract {
    BufferService::contract()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn generated_buffer_keeps_previous_wire_contract() {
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
        let mut previous = Contract {
            interface: id("buffer"),
            types: BTreeMap::new(),
            methods: methods
                .into_iter()
                .map(|(name, arguments, output)| {
                    (name.into(), Method { arguments, output })
                })
                .collect(),
        };
        use composition_compat::ComponentValue;
        previous.interface.major = 3;
        previous.methods.get_mut("keymap").unwrap().arguments =
            vec![crate::keymap::Config::shape(&mut previous.types)];
        previous.methods.get_mut("document").unwrap().arguments =
            vec![revision_shape(), Document::shape(&mut previous.types)];
        for method in ["surface", "window"] {
            let Shape::Object(id) =
                &mut previous.methods.get_mut(method).unwrap().output
            else {
                unreachable!()
            };
            id.major = if method == "window" { 3 } else { 2 };
        }
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
/// 绑定内容owner的Buffer能力；每次调用固定真实租约，清理只使用原代码
pub struct BufferService {
    binding: BoundBuffer,
    executor: LocalExecutor,
}
#[component_interface(namespace = "ui", name = "buffer", version = 3)]
impl BufferService {
    /// pin原owner后读取语义原文；退役、撤权或Buffer不存在时返回能力/脚本错误
    pub async fn text(&self, caller: GuestContext) -> Result<String> {
        let _lease = self.binding.authority.pin(&caller).await?;
        self.binding.text()
    }
    /// 读取当前内容版本，供后续expected乐观并发校验
    pub async fn revision(&self, caller: GuestContext) -> Result<u64> {
        let _lease = self.binding.authority.pin(&caller).await?;
        self.binding.revision()
    }
    /// 注册获授Buffer命名空间内的局部键位；完整校验成功后才发布
    pub async fn keymap(
        &self,
        caller: GuestContext,
        input: crate::keymap::Config,
    ) -> Result<()> {
        let _lease = self.binding.authority.pin(&caller).await?;
        self.binding.bind_keymap(input)
    }
    /// 替换可编辑草稿并重定位共享视图；最多2MiB，版本冲突返回RevisionConflict
    pub async fn edit(
        &self,
        caller: GuestContext,
        expected: u64,
        text: String,
    ) -> Result<u64> {
        let _lease = self.binding.authority.pin(&caller).await?;
        self.binding.edit(expected, text)
    }
    /// 将纯文本转为正文并返回新版本；撤销旧Surface，冲突返回RevisionConflict
    pub async fn update(
        &self,
        caller: GuestContext,
        expected: u64,
        text: String,
    ) -> Result<u64> {
        let _lease = self.binding.authority.pin(&caller).await?;
        self.binding.update(expected, parse_text(&text)?)
    }
    /// 在计算池校验Document，await后再次pin原owner再按expected提交
    ///
    /// 非法文档返回脚本错误，版本冲突返回RevisionConflict；失败保留旧内容
    pub async fn document(
        &self,
        caller: GuestContext,
        expected: u64,
        document: Document,
    ) -> Result<u64> {
        let _lease = self.binding.authority.pin(&caller).await?;
        let document = tokio::task::spawn_blocking(move || document.native())
            .await
            .map_err(foreign)?
            .map_err(foreign)?;
        // 转换期间允许继续收键；提交前复核原内容所有者和绑定
        let _commit_lease = self.binding.authority.pin(&caller).await?;
        self.binding.update(expected, document)
    }
    /// 创建展示同一内容的窗口能力；floating决定临时浮窗或用户平铺视图
    pub async fn window(
        &self,
        caller: GuestContext,
        floating: bool,
    ) -> Result<ObjectRef<super::window::WindowService>> {
        let _lease = self.binding.authority.pin(&caller).await?;
        self.binding
            .window_object(&self.executor, &caller, floating)
    }
    /// 返回绑定原内容owner的场景能力，不额外授予动作注册权限
    pub async fn surface(
        &self,
        caller: GuestContext,
    ) -> Result<ObjectRef<super::surface::Surface>> {
        let _lease = self.binding.authority.pin(&caller).await?;
        self.binding.surface(&self.executor, &caller)
    }
    /// 打开视图并返回Window数值身份；清理期间拒绝创建，关闭视图不删除内容
    pub async fn open(
        &self,
        caller: GuestContext,
        floating: bool,
    ) -> Result<u64> {
        let _lease = self.binding.authority.pin(&caller).await?;
        if caller.is_cleanup() {
            return Err(foreign("退役清理期间不能创建窗口"));
        }
        Ok(self.binding.open_window(floating)?.0)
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
        Rc::new(BufferService {
            binding: self.clone(),
            executor: executor.clone(),
        })
        .export_owned(
            executor,
            self.authority.code.clone(),
            contract().interface,
        )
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
    fn bind_keymap(&self, input: crate::keymap::Config) -> Result<()> {
        let mut ui = self.authority.state.borrow_mut();
        super::keymap::bind_buffer(
            &mut ui,
            &self.key,
            input,
            self.authority.owner.identity(),
        )
        .map_err(foreign)?;
        self.authority.touch();
        Ok(())
    }
    fn edit(&self, expected: u64, text: String) -> Result<u64> {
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
        let revision =
            ui.replace_editor_text(self.id, text).map_err(foreign)?;
        self.authority.touch();
        Ok(revision)
    }
    pub(super) fn update(
        &self,
        expected: u64,
        document: super::document::NativeDocument,
    ) -> Result<u64> {
        let mut ui = self.authority.state.borrow_mut();
        let target = ui
            .desktop
            .buffer_mut(self.id)
            .ok_or_else(|| foreign("Buffer已删除"))?;
        if target.revision != expected {
            return Err(Error::RevisionConflict {
                expected,
                actual: target.revision,
            });
        }
        target.content.blocks = document.blocks;
        target.content.scene = None;
        // 明确替换为正文时退出编辑投影，确保读取与绘制消费同一内容。
        target.content.pane = None;
        target.content.lines = document.lines;
        target.content.items = document.items;
        target.content.pages = document.pages;
        target.revision = target
            .revision
            .checked_add(1)
            .ok_or_else(|| foreign("Buffer revision耗尽"))?;
        self.authority.touch();
        Ok(target.revision)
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
            ui.desktop
                .set_window_options(
                    window,
                    crate::framework::WindowOptions {
                        backdrop: crate::framework::Backdrop::Dim,
                        ..Default::default()
                    },
                )
                .map_err(foreign)?;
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
    ) -> Result<ObjectRef<super::window::WindowService>> {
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
        ObjectRef::new(object)
    }
    fn surface(
        &self,
        executor: &LocalExecutor,
        caller: &GuestContext,
    ) -> Result<ObjectRef<super::surface::Surface>> {
        if caller.is_cleanup() {
            return Err(foreign("清理期间不能创建Surface"));
        }
        ObjectRef::new(super::surface::export(
            executor,
            self.authority.clone(),
            self.id,
        )?)
    }
    fn temporary_windows(&self) -> Rc<RefCell<Vec<WindowId>>> {
        super::desktop_service::temporary_windows(
            &self.registry,
            &self.key,
            self.authority.owner.identity(),
        )
    }
}
fn parse_text(text: &str) -> Result<super::document::NativeDocument> {
    if text.len() > 2_097_152 || text.lines().take(65_537).count() > 65_536 {
        return Err(foreign("文本超过2MiB或65536行，请分页"));
    }
    Document::text(text).native().map_err(foreign)
}
