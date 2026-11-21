//! 命令描述与处理器统一注册；公共回调只能返回提示，业务命令需要显式受限能力
use crate::{bindings::parse_key, commands::SlashCommand};
use composition_compat::{
    ComponentValue, Contract, Effect, ExportObject, GuestContext, Object, ObjectRef, TypedEffect,
    Value as Wire, component_interface,
};
use crossterm::event::{KeyCode, KeyModifiers};
use next_agent::{Application, Error, Result};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
pub const INTERFACE: &str = "ui.commands/v1";
pub(super) const CONTROL: &str = "ui.command_control/v1";
pub use super::builtin_commands::{CommandHandler, CommandHandlerClient};
pub fn handler_contract() -> Contract {
    CommandHandler::contract()
}
pub fn contract() -> Contract {
    CommandDirectory::contract()
}
fn control_contract() -> Contract {
    CommandControl::contract()
}
pub struct CommandDirectory {
    registry: Rc<Registry>,
}
#[component_interface(namespace = "ui", name = "commands", version = 1)]
impl CommandDirectory {
    pub async fn snapshot(&self) -> composition_compat::Result<String> {
        self.registry.snapshot().await
    }
    pub async fn register(
        &self,
        caller: GuestContext,
        input: String,
        callback: ObjectRef<CommandHandler>,
    ) -> composition_compat::Result<TypedEffect<()>> {
        let spec = serde_json::from_str(&input).map_err(foreign)?;
        typed_registration(
            self.registry
                .clone()
                .register(caller, spec, callback.object, false)
                .await?,
        )
    }
}
pub(super) struct CommandControl {
    registry: Rc<Registry>,
}
#[component_interface(namespace = "ui", name = "command_control", version = 1)]
impl CommandControl {
    pub async fn register(
        &self,
        caller: GuestContext,
        input: String,
        callback: ObjectRef<CommandHandler>,
    ) -> composition_compat::Result<TypedEffect<()>> {
        let spec = serde_json::from_str(&input).map_err(foreign)?;
        typed_registration(
            self.registry
                .clone()
                .register(caller, spec, callback.object, true)
                .await?,
        )
    }
    pub async fn execute(
        &self,
        caller: GuestContext,
        input: String,
    ) -> composition_compat::Result<String> {
        let request = serde_json::from_str(&input).map_err(foreign)?;
        serde_json::to_string(&self.registry.execute(caller, request).await).map_err(foreign)
    }
}
fn typed_registration(effect: Effect) -> composition_compat::Result<TypedEffect<()>> {
    // 通知失败也不能用?丢掉注册回执；value与undo必须原样一起交回内核
    Ok(TypedEffect {
        value: effect.value.and_then(<() as ComponentValue>::from_value),
        undo: effect.undo,
    })
}

#[cfg(test)]
mod contract_tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    #[test]
    fn generated_public_and_control_directories_keep_previous_contracts() {
        let handler = InterfaceId {
            namespace: "ui".into(),
            name: "command_handler".into(),
            major: 1,
        };
        let register = Method {
            arguments: vec![Shape::String, Shape::Object(handler)],
            output: Shape::Null,
        };
        let public = Contract {
            interface: InterfaceId {
                namespace: "ui".into(),
                name: "commands".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([
                ("register".into(), register.clone()),
                (
                    "snapshot".into(),
                    Method {
                        arguments: vec![],
                        output: Shape::String,
                    },
                ),
            ]),
        };
        let control = Contract {
            interface: InterfaceId {
                namespace: "ui".into(),
                name: "command_control".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([
                ("register".into(), register),
                (
                    "execute".into(),
                    Method {
                        arguments: vec![Shape::String],
                        output: Shape::String,
                    },
                ),
            ]),
        };
        assert_eq!(
            contract().fingerprint().unwrap(),
            public.fingerprint().unwrap()
        );
        assert_eq!(
            control_contract().fingerprint().unwrap(),
            control.fingerprint().unwrap()
        );
    }
    #[test]
    fn failed_notification_keeps_the_registration_cleanup_receipt() {
        let effect = Effect::failed(
            composition_compat::Error::Closed,
            Some(Box::new(|_| Box::pin(async { Ok(()) }))),
        );
        let typed = typed_registration(effect).unwrap();
        assert_eq!(typed.value, Err(composition_compat::Error::Closed));
        assert!(typed.undo.is_some());
    }
}
#[derive(Clone)]
struct Entry {
    spec: SlashCommand,
    owner: composition_core::ActivationOwner,
    callback: Object,
    trusted: bool,
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invocation {
    pub text: String,
    pub generation: u64,
    pub window: Option<u64>,
    pub buffer: Option<u64>,
    pub agent: Option<next_agent::Id>,
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum Execution {
    Notice(String),
    Builtin(super::desktop::InputReply),
}
struct Registry {
    desktop: RefCell<Option<super::control::ControlClient>>,
    entries: RefCell<BTreeMap<String, Entry>>,
    next: std::cell::Cell<u64>,
    runtime: composition_core::Runtime,
    changes: tokio::sync::watch::Sender<u64>,
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::InvalidOperation(error.to_string())
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("命令组件调用失败：{error}"))
}
fn validate(spec: &SlashCommand) -> Result<()> {
    if !spec.name.starts_with('/')
        || spec.name.len() < 2
        || spec.name.len() > 40
        || !spec.name[1..]
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "_-".contains(character))
        || spec.usage.len() > 256
        || spec.description.is_empty()
        || spec.description.len() > 256
        || spec.generation != 0
    {
        return Err(Error::Configuration("无效命令描述或generation".into()));
    }
    if let Some(shortcut) = &spec.shortcut {
        let key = parse_key(shortcut)?;
        let character = match key.code {
            KeyCode::Char(character) => Some(character.to_ascii_lowercase()),
            _ => None,
        };
        let reserved = (key.modifiers.contains(KeyModifiers::CONTROL)
            && character.is_some_and(|character| "cdw".contains(character)))
            || (key.modifiers.contains(KeyModifiers::ALT)
                && character.is_some_and(|character| "1234".contains(character)))
            || matches!(
                key.code,
                KeyCode::Enter | KeyCode::Tab | KeyCode::Esc | KeyCode::F(5..=9)
            );
        let valid = matches!(key.code, KeyCode::F(1..=24))
            || (matches!(key.code, KeyCode::Char(_))
                && key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT));
        if reserved || !valid {
            return Err(Error::Configuration(
                "扩展快捷键冲突或可能抢占文本输入".into(),
            ));
        }
    }
    Ok(())
}
pub(super) async fn install(
    application: &Application,
    root: &GuestContext,
    changes: tokio::sync::watch::Sender<u64>,
) -> Result<()> {
    application
        .interfaces()
        .declare_contract(handler_contract())
        .map_err(bridge)?;
    let registry = Rc::new(Registry {
        desktop: RefCell::new(None),
        entries: RefCell::new(BTreeMap::new()),
        next: std::cell::Cell::new(1),
        runtime: application.runtime(),
        changes,
    });
    application
        .install_in::<CommandRegistryAssembly>(root, CommandRegistryAssemblyInputs { registry })
        .await
        .map_err(bridge)?;
    Ok(())
}
#[derive(composition_host::Component)]
#[component(contracts=vec![contract(),control_contract()],exports=export_command_registry)]
struct CommandRegistryAssembly {
    #[inject]
    desktop: super::control::ControlClient,
    #[input]
    registry: Rc<Registry>,
}
fn export_command_registry(
    instance: Rc<CommandRegistryAssembly>,
    owner: GuestContext,
    executor: composition_compat::LocalExecutor,
) -> composition_compat::Result<Vec<Object>> {
    *instance.registry.desktop.borrow_mut() = Some(instance.desktop.clone());
    let public = Rc::new(CommandDirectory {
        registry: instance.registry.clone(),
    })
    .export(&executor, owner.clone())?;
    let private = Rc::new(CommandControl {
        registry: instance.registry.clone(),
    })
    .export(&executor, owner)?;
    Ok(vec![public, private])
}
impl Registry {
    async fn snapshot(&self) -> composition_compat::Result<String> {
        let status = self.runtime.status().await?;
        let specs = self
            .entries
            .borrow()
            .values()
            .filter(|entry| {
                status
                    .get(entry.owner.identity().fiber)
                    .is_some_and(|fiber| {
                        fiber.epoch == entry.owner.identity().epoch
                            && !fiber.retired
                            && fiber.state == composition_core::FiberState::Active
                    })
            })
            .map(|entry| entry.spec.clone())
            .collect::<Vec<_>>();
        serde_json::to_string(&specs).map_err(foreign)
    }
    async fn register(
        self: Rc<Self>,
        caller: GuestContext,
        mut spec: SlashCommand,
        callback: Object,
        trusted: bool,
    ) -> composition_compat::Result<Effect> {
        if self.entries.borrow().len() >= 256 {
            return Err(foreign("命令目录最多256项"));
        }
        validate(&spec).map_err(foreign)?;
        if callback.fingerprint() != handler_contract().fingerprint()? {
            return Err(composition_compat::Error::ContractMismatch(
                "ui.command_handler/v1".into(),
            ));
        }
        let previous = self.entries.borrow().get(&spec.name).cloned();
        if let Some(previous) = previous
            && previous.owner.pin_live().await.is_ok()
        {
            return Err(foreign("命令名已注册"));
        }
        let status = self.runtime.status().await?;
        if let Some(shortcut) = &spec.shortcut {
            let key = parse_key(shortcut).map_err(foreign)?;
            if self.entries.borrow().values().any(|entry| {
                entry
                    .spec
                    .shortcut
                    .as_deref()
                    .and_then(|key| parse_key(key).ok())
                    .is_some_and(|existing| {
                        existing.code == key.code && existing.modifiers == key.modifiers
                    })
                    && status
                        .get(entry.owner.identity().fiber)
                        .is_some_and(|fiber| {
                            !fiber.retired && fiber.epoch == entry.owner.identity().epoch
                        })
            }) {
                return Err(foreign("扩展快捷键重复"));
            }
        }
        let generation = self.next.get();
        self.next.set(
            generation
                .checked_add(1)
                .ok_or_else(|| foreign("命令generation耗尽"))?,
        );
        spec.generation = generation;
        let desktop = self.desktop.borrow().clone();
        let name = spec.name.clone();
        let identity = caller.identity();
        self.entries.borrow_mut().insert(
            name.clone(),
            Entry {
                spec,
                owner: caller.core_owner(),
                callback,
                trusted,
            },
        );
        // 先发布再失效缓存；即使通知失败也必须返回注册回执供调用方清理
        let notification = if let Some(desktop) = desktop {
            desktop
                .in_context(caller.clone())
                .commands_dirty()
                .await
                .map(|_| Wire::Null)
        } else {
            Ok(Wire::Null)
        };
        super::desktop::touch(&self.changes);
        let mut effect = Effect::new(
            Wire::Null,
            Box::new(move |context| {
                Box::pin(async move {
                    let remove = self.entries.borrow().get(&name).is_some_and(|entry| {
                        entry.owner.identity() == identity && entry.spec.generation == generation
                    });
                    if remove {
                        self.entries.borrow_mut().remove(&name);
                        super::desktop::touch(&self.changes);
                        let desktop = self.desktop.borrow().clone();
                        if let Some(desktop) = desktop {
                            desktop
                                .in_context(context)
                                .commands_changed(
                                    serde_json::to_string(&(name, generation)).map_err(foreign)?,
                                )
                                .await?;
                        }
                    }
                    Ok(())
                })
            }),
        );
        effect.value = notification;
        Ok(effect)
    }
    async fn execute(&self, caller: GuestContext, request: Invocation) -> Result<Execution> {
        let name = request.text.split_whitespace().next().unwrap_or("");
        let entry = self
            .entries
            .borrow()
            .get(name)
            .cloned()
            .ok_or_else(|| Error::InvalidArguments(format!("命令不存在或已卸载：{name}")))?;
        if entry.spec.generation != request.generation {
            return Err(Error::InvalidTransition("命令注册代次已变化".into()));
        }
        let _lease = entry
            .owner
            .pin_live()
            .await
            .map_err(|error| bridge(error.into()))?;
        let callback = CommandHandlerClient::new(entry.callback, caller).map_err(bridge)?;
        let output = callback
            .invoke(serde_json::to_string(&request)?)
            .await
            .map_err(bridge)?;
        if entry.trusted {
            let reply = serde_json::from_str::<Result<super::desktop::InputReply>>(&output)??;
            Ok(Execution::Builtin(reply))
        } else {
            if output.len() > 16_384 {
                return Err(Error::InvalidOutput("命令提示超过16KiB".into()));
            }
            Ok(Execution::Notice(output))
        }
    }
}
pub(super) async fn snapshot(
    application: &Application,
    root: &GuestContext,
) -> Result<Vec<SlashCommand>> {
    let scope = application
        .scope_in(root, "ui.commands.snapshot", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let client = CommandDirectoryClient::new(object, scope.context()).map_err(bridge)?;
        let output = client.snapshot().await.map_err(bridge)?;
        serde_json::from_str(&output).map_err(Error::from)
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}
pub(super) async fn execute(
    application: &Application,
    root: &GuestContext,
    request: Invocation,
) -> Result<Execution> {
    let scope = application
        .scope_in(root, "ui.commands.execute", vec![CONTROL.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(CONTROL).await.map_err(bridge)?;
        let client = CommandControlClient::new(object, scope.context()).map_err(bridge)?;
        let output = client
            .execute(serde_json::to_string(&request)?)
            .await
            .map_err(bridge)?;
        serde_json::from_str::<Result<Execution>>(&output).map_err(Error::from)?
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}
