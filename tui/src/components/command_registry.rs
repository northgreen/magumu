//! 命令描述与处理器统一注册；公共回调只能返回提示，业务命令需要显式受限能力
use crate::{bindings::parse_key, commands::SlashCommand};
use composition_compat::{
    Contract, Effect, GuestContext, InterfaceId, Method, Object, Shape, Value as Wire,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use next_agent::{Application, Error, Result};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
pub const INTERFACE: &str = "ui.commands/v1";
pub(super) const CONTROL: &str = "ui.command_control/v1";
fn id(name: &str) -> InterfaceId {
    InterfaceId {
        namespace: "ui".into(),
        name: name.into(),
        major: 1,
    }
}
pub fn handler_contract() -> Contract {
    Contract {
        interface: id("command_handler"),
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "invoke".into(),
            Method {
                arguments: vec![Shape::String],
                output: Shape::String,
            },
        )]),
    }
}
pub fn contract() -> Contract {
    Contract {
        interface: id("commands"),
        types: BTreeMap::new(),
        methods: BTreeMap::from([
            (
                "register".into(),
                Method {
                    arguments: vec![Shape::String, Shape::Object(id("command_handler"))],
                    output: Shape::Null,
                },
            ),
            (
                "snapshot".into(),
                Method {
                    arguments: vec![],
                    output: Shape::String,
                },
            ),
        ]),
    }
}
fn control_contract() -> Contract {
    Contract {
        interface: id("command_control"),
        types: BTreeMap::new(),
        methods: BTreeMap::from([
            ("register".into(), contract().methods["register"].clone()),
            (
                "execute".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::String,
                },
            ),
        ]),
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
    desktop: RefCell<Option<Object>>,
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
        .provide_bundle_in(
            root,
            vec![contract(), control_contract()],
            vec![super::control::INTERFACE.into()],
            move |owner, executor| {
                let registry = registry.clone();
                Box::pin(async move {
                    *registry.desktop.borrow_mut() =
                        Some(owner.require_object(super::control::INTERFACE).await?);
                    let mut objects = vec![];
                    for trusted in [false, true] {
                        let registry = registry.clone();
                        let descriptor = if trusted {
                            control_contract()
                        } else {
                            contract()
                        };
                        objects.push(Object::export(
                            &executor,
                            owner.clone(),
                            descriptor,
                            move |caller, method, args| {
                                let registry = registry.clone();
                                Box::pin(async move {
                                    registry.dispatch(caller, &method, args, trusted).await
                                })
                            },
                        )?);
                    }
                    Ok(objects)
                })
            },
        )
        .await
        .map_err(bridge)?;
    Ok(())
}
impl Registry {
    async fn dispatch(
        self: Rc<Self>,
        caller: GuestContext,
        method: &str,
        mut args: Vec<Wire>,
        trusted: bool,
    ) -> composition_compat::Result<Effect> {
        if method == "snapshot" {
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
            return Ok(Effect::read(Wire::String(
                serde_json::to_string(&specs).map_err(foreign)?,
            )));
        }
        let Wire::String(input) = args.remove(0) else {
            unreachable!()
        };
        if method == "execute" {
            let request: Invocation = serde_json::from_str(&input).map_err(foreign)?;
            let output = self.execute(caller, request).await;
            return Ok(Effect::read(Wire::String(
                serde_json::to_string(&output).map_err(foreign)?,
            )));
        }
        let mut spec: SlashCommand = serde_json::from_str(&input).map_err(foreign)?;
        if self.entries.borrow().len() >= 256 {
            return Err(foreign("命令目录最多256项"));
        }
        validate(&spec).map_err(foreign)?;
        let Wire::Object(callback) = args.remove(0) else {
            unreachable!()
        };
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
                .invoke(&caller, "commands_dirty", vec![])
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
                                .invoke(
                                    &context,
                                    "commands_changed",
                                    vec![Wire::String(
                                        serde_json::to_string(&(name, generation))
                                            .map_err(foreign)?,
                                    )],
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
        let Wire::String(output) = entry
            .callback
            .invoke(
                &caller,
                "invoke",
                vec![Wire::String(serde_json::to_string(&request)?)],
            )
            .await
            .map_err(bridge)?
        else {
            return Err(Error::InvalidOutput("命令处理器返回错误类型".into()));
        };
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
        let Wire::String(output) = scope
            .call(&object, "snapshot", vec![])
            .await
            .map_err(bridge)?
        else {
            return Err(Error::Protocol("命令目录返回错误类型".into()));
        };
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
        let Wire::String(output) = scope
            .call(
                &object,
                "execute",
                vec![Wire::String(serde_json::to_string(&request)?)],
            )
            .await
            .map_err(bridge)?
        else {
            return Err(Error::Protocol("命令处理器返回错误类型".into()));
        };
        serde_json::from_str::<Result<Execution>>(&output).map_err(Error::from)?
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}
pub(super) fn shortcut(spec: &SlashCommand, key: KeyEvent) -> bool {
    spec.shortcut
        .as_deref()
        .and_then(|key| parse_key(key).ok())
        .is_some_and(|candidate| candidate.code == key.code && candidate.modifiers == key.modifiers)
}
