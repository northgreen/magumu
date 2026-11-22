//! Desktop能力装配与内容绑定生命周期。业务状态只在Ui中，注册表仅保存能力归属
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
use composition_compat::{
    Contract, Effect, Error, ExportObject, GuestContext, LocalExecutor, Object, ObjectRef, Result,
    Value as Wire, component_interface,
};
use composition_core::{ActivationOwner, BindingId};
use composition_host::Application;
#[cfg(test)]
use std::collections::BTreeMap;
use std::{cell::RefCell, rc::Rc};
use tokio::sync::watch;
pub(super) type Registry = Rc<super::registrations::Registrations<String, Binding>>;
#[derive(Clone)]
pub(super) struct Binding {
    buffer: BufferId,
    owner: ActivationOwner,
    temporary: Rc<RefCell<Vec<WindowId>>>,
}
impl super::registrations::OwnedRegistration for Binding {
    fn identity(&self) -> BindingId {
        self.owner.identity()
    }
}
/// 句柄可能在同一owner再次attach后继续使用，浮窗归当前附着清理，而不是旧句柄快照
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
}
pub struct DesktopApi {
    service: DesktopService,
    executor: LocalExecutor,
    code: ActivationOwner,
}
#[component_interface(namespace = "ui", name = "desktop", version = 2)]
impl DesktopApi {
    pub fn detach(&self, caller: GuestContext) -> Result<()> {
        self.service.detach(caller.identity());
        Ok(())
    }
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
        previous.interface.major = 2;
        let Shape::Object(buffer) = &mut previous.methods.get_mut("attach").unwrap().output else {
            unreachable!()
        };
        buffer.major = 2;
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
    let (owner, authority): (GuestContext, composition_host::authority::Authority) =
        authority_slot.borrow_mut().take().ok_or(Error::Closed)?;
    authority
        .install_facade(
            application,
            &owner,
            "desktop",
            vec![
                engine_contract(desktop_contract()).interface.key(),
                engine_contract(super::control::contract()).interface.key(),
            ],
        )
        .await?;
    Ok(())
}
#[derive(composition_host::Component)]
#[component(contracts=vec![engine_contract(desktop_contract()),engine_contract(super::control::contract())],exports=export_desktop)]
struct DesktopAssembly {
    #[input]
    desktop: DesktopService,
    #[input]
    application: Application,
    #[input]
    root: GuestContext,
    #[input]
    authority_slot: Rc<RefCell<Option<(GuestContext, composition_host::authority::Authority)>>>,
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
        state: instance.desktop.state.clone(),
        changes: instance.desktop.changes.clone(),
    };
    let public = instance.desktop.export(&owner, &executor)?;
    let private = control.export(owner.clone(), &executor)?;
    let snapshot = private.clone();
    let authority = composition_host::authority::Authority::new(
        vec![public.clone(), private.clone()],
        move |caller| {
            let snapshot = snapshot.clone();
            Box::pin(async move { snapshot.invoke(&caller, "snapshot", vec![]).await })
        },
    )?;
    *instance.authority_slot.borrow_mut() = Some((owner.clone(), authority));
    [public, private]
        .into_iter()
        .map(|source| {
            Object::export(
                &executor,
                owner.clone(),
                engine_contract(source.contract().clone()),
                move |caller, method, args| {
                    let source = source.clone();
                    Box::pin(async move {
                        Ok(Effect::read(source.invoke(&caller, &method, args).await?))
                    })
                },
            )
        })
        .collect()
}
impl DesktopService {
    fn export(&self, owner: &GuestContext, executor: &LocalExecutor) -> Result<Object> {
        Rc::new(DesktopApi {
            service: self.clone(),
            executor: executor.clone(),
            code: owner.core_owner(),
        })
        .export(executor, owner.clone())
    }

    fn detach(&self, identity: BindingId) {
        let mut ui = self.state.borrow_mut();
        let buffers = ui
            .desktop
            .buffers()
            .filter(|buffer| buffer.content.provider == Some(identity))
            .map(|buffer| buffer.id)
            .collect::<Vec<_>>();
        for id in buffers {
            ui.desktop.buffer_mut(id).unwrap().content.offline = true;
        }
        touch(&self.changes);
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
        register_cleanup(caller, executor, cleanup).await?;
        let buffer = BoundBuffer {
            authority: self.authority(&key, &binding, code),
            key,
            id: binding.buffer,
            registry: self.registry.clone(),
        };
        touch(&self.changes);
        buffer.export(executor)
    }
    async fn check_available(&self, key: &str, caller: &GuestContext) -> Result<()> {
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
    fn bind(&self, key: &str, title: String, caller: &GuestContext) -> Result<Binding> {
        // TODO：将候选Buffer/Surface初始化写入独立草稿，再于cutover导入。
        // 当前共享UI修改明确属于不可回滚初始化副作用，失败须报告PartialEffects。
        if let Some(publication) = caller.view().publication() {
            publication.record_shared_effect();
        }
        let owner = caller.core_owner();
        let existing = self
            .registry
            .borrow()
            .get(key)
            .map(|binding| binding.buffer);
        let mut ui = self.state.borrow_mut();
        if existing.is_none()
            && ui.desktop.buffers().any(|buffer| {
                super::content::buffer_key(buffer.content.kind, buffer.content.agent) == key
            })
        {
            return Err(foreign(
                "内置Buffer由内容提供者更新，扩展不能接管用户草稿或历史",
            ));
        }
        let id = existing.unwrap_or_else(|| {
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
            owner,
            temporary: Rc::new(RefCell::new(Vec::new())),
        };
        self.registry.insert(key.into(), binding.clone(), caller)?;
        Ok(binding)
    }
    fn authority(&self, key: &str, binding: &Binding, code: ActivationOwner) -> Authority {
        let registry = self.registry.clone();
        let key = key.to_owned();
        let identity = binding.owner.identity();
        Authority {
            state: self.state.clone(),
            code,
            owner: binding.owner.clone(),
            changes: self.changes.clone(),
            valid: Rc::new(move || registry.owned(&key, identity).is_some()),
        }
    }
}
/// 清理固定原绑定，不查找同名新提供者的资源；用户窗口和Buffer最后内容保留
#[derive(Clone)]
struct AttachmentCleanup {
    service: DesktopService,
    key: String,
    binding: Binding,
}
impl AttachmentCleanup {
    fn effect(self) -> Effect {
        Effect::new(
            Wire::Null,
            Box::new(move |_| Box::pin(async move { self.release() })),
        )
    }
    fn release(self) -> Result<()> {
        let windows = std::mem::take(&mut *self.binding.temporary.borrow_mut());
        let mut ui = self.service.state.borrow_mut();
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
        if still_bound && let Some(buffer) = ui.desktop.buffer_mut(self.binding.buffer) {
            buffer.content.offline = true;
        }
        touch(&self.service.changes);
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
async fn register_cleanup(
    caller: &GuestContext,
    executor: &LocalExecutor,
    cleanup: AttachmentCleanup,
) -> Result<()> {
    let endpoint = executor.endpoint(move |_, _| {
        let cleanup = cleanup.clone();
        Box::pin(async move { Ok(cleanup.effect()) })
    })?;
    caller.invoke(endpoint, Wire::Null).await?;
    Ok(())
}
fn validate_identity(key: &str, title: &str) -> Result<()> {
    if key.is_empty() || key.len() > 128 || title.len() > 256 {
        return Err(foreign("无效Buffer键或标题"));
    }
    Ok(())
}
