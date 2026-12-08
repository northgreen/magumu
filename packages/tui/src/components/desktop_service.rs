//! Desktop能力装配与内容绑定生命周期。业务状态只在Ui中，注册表仅保存能力归属
mod cleanup;
mod image_import;
use super::{
    authority::Authority,
    buffer::BoundBuffer,
    control::Control,
    desktop::{desktop_contract, touch},
};
use crate::{
    Ui,
    framework::{BufferId, WindowId},
    workspace::AppBuffer,
};
use cleanup::{AttachmentCleanup, register_cleanup};
use composition_compat::{
    Contract, Effect, Error, ExportObject, GuestContext, LocalExecutor, Object,
    ObjectRef, Result, component_interface,
};
use composition_core::{ActivationOwner, BindingId};
use composition_host::Application;
pub use image_import::{ImageImport, ImageImportClient};
#[cfg(test)]
use std::collections::BTreeMap;
use std::{cell::RefCell, rc::Rc};
use tokio::sync::watch;
pub(super) type Registry =
    Rc<super::registrations::Registrations<String, Binding>>;
#[derive(Clone)]
pub(super) struct Binding {
    buffer: BufferId,
    lease: u64,
    owner: ActivationOwner,
    temporary: Rc<RefCell<Vec<WindowId>>>,
    access: super::ui_draft::Access,
}
impl super::registrations::OwnedRegistration for Binding {
    fn identity(&self) -> BindingId {
        self.owner.identity()
    }
}
/// 句柄可能在同一 owner 再次 attach 后继续使用；浮窗归当前附着清理，旧句柄快照只用于只读定位
pub(super) fn temporary_windows(
    registry: &Registry,
    key: &str,
    owner: BindingId,
) -> Rc<RefCell<Vec<WindowId>>> {
    registry
        .owned(&key.to_owned(), owner)
        .expect("调用前已校验内容绑定")
        .temporary
        .clone()
}
#[derive(Clone)]
struct DesktopService {
    state: Rc<RefCell<Ui>>,
    registry: Registry,
    changes: watch::Sender<u64>,
    drafts: Rc<RefCell<Vec<std::rc::Weak<super::ui_draft::Draft>>>>,
    resource: composition_core::PublicationResource,
    image_jobs: std::sync::Arc<tokio::sync::Semaphore>,
}
/// 普通内容可持有的Desktop门面；只允许attach/detach自身内容
pub struct DesktopApi {
    service: DesktopService,
    executor: LocalExecutor,
    code: ActivationOwner,
}
#[component_interface(namespace = "ui", name = "desktop", version = 3)]
impl DesktopApi {
    /// 撤销调用owner的交互和临时浮窗；保留最后内容、草稿及用户平铺窗口
    pub fn detach(&self, caller: GuestContext) -> Result<()> {
        self.service.detach(caller.identity());
        Ok(())
    }
    /// pin活跃调用owner并绑定命名空间内Buffer；同owner重复附着复用内容身份
    ///
    /// 候选发布前操作私有草稿，cutover统一复核；无效身份/冲突返回能力错误
    pub async fn attach(
        &self,
        caller: GuestContext,
        key: String,
        title: String,
    ) -> Result<ObjectRef<super::buffer::BufferService>> {
        let buffer = self
            .service
            .attach(&caller, &self.executor, self.code.clone(), key, title)
            .await?;
        ObjectRef::new(buffer)
    }
}
pub(super) fn contract() -> Contract {
    DesktopApi::contract()
}
#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    #[test]
    fn generated_desktop_keeps_previous_wire_contract() {
        let mut previous = Contract {
            interface: InterfaceId {
                namespace: "ui".into(),
                name: "desktop".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([
                (
                    "detach".into(),
                    Method {
                        arguments: vec![],
                        output: Shape::Null,
                    },
                ),
                (
                    "attach".into(),
                    Method {
                        arguments: vec![Shape::String, Shape::String],
                        output: Shape::Object(InterfaceId {
                            namespace: "ui".into(),
                            name: "buffer".into(),
                            major: 1,
                        }),
                    },
                ),
            ]),
        };
        previous.interface.major = 3;
        let Shape::Object(buffer) =
            &mut previous.methods.get_mut("attach").unwrap().output
        else {
            unreachable!()
        };
        buffer.major = 3;
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
fn foreign(error: impl std::fmt::Display) -> Error {
    Error::Script(error.to_string())
}
/// 只装配同一组件的公开Desktop与受限Control，不在工厂里展开实际方法实现
pub(super) async fn install(
    application: &Application,
    root: &GuestContext,
    state: Rc<RefCell<Ui>>,
    changes: watch::Sender<u64>,
) -> Result<()> {
    let authority_slot = Rc::new(RefCell::new(None));
    let desktop = DesktopService {
        state,
        registry: Rc::new(Default::default()),
        changes,
        drafts: Rc::new(RefCell::new(Vec::new())),
        resource: Default::default(),
        image_jobs: std::sync::Arc::new(tokio::sync::Semaphore::new(1)),
    };
    application
        .install_in::<DesktopAssembly>(
            root,
            DesktopAssemblyInputs {
                desktop,
                application: application.clone(),
                root: root.clone(),
                authority_slot: authority_slot.clone(),
            },
        )
        .await?;
    let (owner, authority): (
        GuestContext,
        composition_host::authority::Authority,
    ) = authority_slot.borrow_mut().take().ok_or(Error::Closed)?;
    authority
        .install_facade(
            application,
            &owner,
            "desktop",
            vec![
                engine_contract(desktop_contract()).interface.key(),
                engine_contract(super::control::contract()).interface.key(),
                engine_contract(ImageImport::contract()).interface.key(),
                engine_contract(super::group_control::GroupControl::contract())
                    .interface
                    .key(),
                engine_contract(super::notify::Notify::contract())
                    .interface
                    .key(),
            ],
        )
        .await?;
    Ok(())
}
#[derive(composition_host::Component)]
#[component(
    contracts = vec![
        engine_contract(desktop_contract()),
        engine_contract(super::control::contract()),
        engine_contract(ImageImport::contract()),
        engine_contract(super::group_control::GroupControl::contract()),
        engine_contract(super::notify::Notify::contract()),
    ],
    exports = export_desktop,
)]
struct DesktopAssembly {
    #[input]
    desktop: DesktopService,
    #[input]
    application: Application,
    #[input]
    root: GuestContext,
    #[input]
    authority_slot: Rc<
        RefCell<Option<(GuestContext, composition_host::authority::Authority)>>,
    >,
}
fn engine_contract(mut contract: Contract) -> Contract {
    contract.interface.name.push_str("_engine");
    contract
}
fn export_desktop(
    instance: Rc<DesktopAssembly>,
    owner: GuestContext,
    executor: LocalExecutor,
) -> Result<Vec<Object>> {
    let control = Control {
        application: instance.application.clone(),
        root: instance.root.clone(),
        code_owner: owner.core_owner(),
        state: instance.desktop.state.clone(),
        changes: instance.desktop.changes.clone(),
    };
    let public = instance.desktop.export(&owner, &executor)?;
    let images = Rc::new(ImageImport::new(
        instance.desktop.clone(),
        owner.core_owner(),
    ))
    .export(&executor, owner.clone())?;
    let private = control.export(owner.clone(), &executor)?;
    let notify = Rc::new(super::notify::Notify::new(
        instance.desktop.state.clone(),
        instance.desktop.changes.clone(),
    ))
    .export(&executor, owner.clone())?;
    let snapshot = private.clone();
    let groups = Rc::new(super::group_control::GroupControl {
        state: instance.desktop.state.clone(),
        changes: instance.desktop.changes.clone(),
    })
    .export(&executor, owner.clone())?;
    let authority = composition_host::authority::Authority::new_typed::<
        super::DesktopSnapshot,
        _,
    >(
        vec![
            public.clone(),
            private.clone(),
            images.clone(),
            groups.clone(),
            notify.clone(),
        ],
        move |caller| {
            let snapshot = snapshot.clone();
            Box::pin(async move {
                snapshot.invoke(&caller, "snapshot", vec![]).await
            })
        },
    )?;
    *instance.authority_slot.borrow_mut() = Some((owner.clone(), authority));
    [public, private, images, groups, notify]
        .into_iter()
        .map(|source| {
            Object::export(
                &executor,
                owner.clone(),
                engine_contract(source.contract().clone()),
                move |caller, method, args| {
                    let source = source.clone();
                    Box::pin(async move {
                        Ok(Effect::read(
                            source.invoke(&caller, &method, args).await?,
                        ))
                    })
                },
            )
        })
        .collect()
}
impl DesktopService {
    fn export(
        &self,
        owner: &GuestContext,
        executor: &LocalExecutor,
    ) -> Result<Object> {
        Rc::new(DesktopApi {
            service: self.clone(),
            executor: executor.clone(),
            code: owner.core_owner(),
        })
        .export(executor, owner.clone())
    }

    fn detach(&self, identity: BindingId) {
        let mut published = false;
        for binding in self.registry.owned_entries(identity).values() {
            let mut ui = binding.access.borrow_mut();
            if let Some(buffer) = ui.desktop.buffer_mut(binding.buffer) {
                buffer.content.offline = true;
            }
            published |= !binding.access.is_staged();
        }
        if published {
            touch(&self.changes);
        }
    }
    async fn attach(
        &self,
        caller: &GuestContext,
        executor: &LocalExecutor,
        code: ActivationOwner,
        key: String,
        title: String,
    ) -> Result<Object> {
        validate_identity(&key, &title)?;
        self.check_available(&key, caller).await?;
        let binding = self.bind(&key, title, caller)?;
        let cleanup = AttachmentCleanup {
            service: self.clone(),
            key: key.clone(),
            binding: binding.clone(),
        };
        if let Err(error) =
            register_cleanup(caller, executor, cleanup.clone()).await
        {
            // 未获得受管回执时由本地收回候选，不能留下无owner清理的私有草稿。
            cleanup.release()?;
            return Err(error);
        }
        let buffer = BoundBuffer {
            authority: self.authority(&key, &binding, code),
            key,
            id: binding.buffer,
            registry: self.registry.clone(),
        };
        if !binding.access.is_staged() {
            touch(&self.changes);
        }
        buffer.export(executor)
    }
    async fn check_available(
        &self,
        key: &str,
        caller: &GuestContext,
    ) -> Result<()> {
        // 不让注册表借用跨越内核pin请求；旧内容提供者退役后允许复用Buffer身份
        let previous = self
            .registry
            .borrow()
            .get(key)
            .map(|binding| binding.owner.clone());
        if let Some(previous) = previous
            && previous.identity() != caller.identity()
            && previous.pin_live().await.is_ok()
            && !self.registry.can_replace(&key.to_owned(), caller)
        {
            return Err(foreign("Buffer仍有活跃内容提供者"));
        }
        Ok(())
    }
    fn bind(
        &self,
        key: &str,
        title: String,
        caller: &GuestContext,
    ) -> Result<Binding> {
        let access = self.access(caller)?;
        let owner = caller.core_owner();
        let attached = self.registry.owned(&key.to_owned(), caller.identity());
        let existing = self
            .registry
            .borrow()
            .get(key)
            .map(|binding| binding.buffer)
            .or_else(|| attached.as_ref().map(|binding| binding.buffer));
        let mut ui = access.borrow_mut();
        if existing.is_none()
            && ui.desktop.buffers().any(|buffer| {
                super::content::buffer_key(
                    buffer.content.kind,
                    buffer.content.agent,
                ) == key
            })
        {
            return Err(foreign(
                "内置Buffer由内容提供者更新，扩展不能接管用户草稿或历史",
            ));
        }
        let id = existing
            .filter(|id| ui.desktop.buffer(*id).is_some())
            .unwrap_or_else(|| {
                ui.desktop
                    .create_buffer(title.clone(), AppBuffer::extension())
            });
        if let Some(buffer) = ui.desktop.buffer_mut(id) {
            buffer.title = title;
            buffer.content.keymap_key = Some(key.into());
            buffer.content.provider = Some(owner.identity());
            buffer.content.offline = false;
            buffer.content.error = None;
        }
        let binding = Binding {
            buffer: id,
            lease: ui.desktop.retain_buffer(id).map_err(foreign)?,
            owner,
            temporary: attached.map_or_else(
                || Rc::new(RefCell::new(Vec::new())),
                |binding| binding.temporary,
            ),
            access: access.clone(),
        };
        self.track(caller, id, key);
        if !self
            .registry
            .replace_owned(&key.to_owned(), binding.clone())
        {
            self.registry.insert(key.into(), binding.clone(), caller)?;
        }
        Ok(binding)
    }
    fn authority(
        &self,
        key: &str,
        binding: &Binding,
        code: ActivationOwner,
    ) -> Authority {
        let registry = self.registry.clone();
        let key = key.to_owned();
        let identity = binding.owner.identity();
        Authority {
            state: binding.access.clone(),
            code,
            owner: binding.owner.clone(),
            changes: self.changes.clone(),
            valid: Rc::new(move || registry.owned(&key, identity).is_some()),
        }
    }
    fn access(&self, caller: &GuestContext) -> Result<super::ui_draft::Access> {
        let Some(publication) =
            caller.view().publication().filter(|p| !p.is_visible())
        else {
            return Ok(super::ui_draft::Access::live(self.state.clone()));
        };
        self.drafts
            .borrow_mut()
            .retain(|draft| draft.strong_count() > 0);
        let existing = self
            .drafts
            .borrow()
            .iter()
            .filter_map(std::rc::Weak::upgrade)
            .find(|draft| draft.publication.same_batch(&publication));
        let draft = if let Some(draft) = existing {
            draft
        } else {
            let draft = super::ui_draft::Draft::create(
                &self.state,
                publication,
                self.changes.clone(),
                &self.resource,
            )?;
            self.drafts.borrow_mut().push(Rc::downgrade(&draft));
            draft
        };
        Ok(super::ui_draft::Access::staged(self.state.clone(), draft))
    }
    fn track(&self, caller: &GuestContext, id: BufferId, key: &str) {
        let Some(publication) =
            caller.view().publication().filter(|p| !p.is_visible())
        else {
            return;
        };
        for draft in self
            .drafts
            .borrow()
            .iter()
            .filter_map(std::rc::Weak::upgrade)
        {
            if draft.publication.same_batch(&publication) {
                draft.track(id, key, caller.identity());
            }
        }
    }
}
fn validate_identity(key: &str, title: &str) -> Result<()> {
    if key.is_empty() || key.len() > 128 || title.len() > 256 {
        return Err(foreign("无效Buffer键或标题"));
    }
    Ok(())
}
