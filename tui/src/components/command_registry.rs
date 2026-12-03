//! 命令描述与处理器统一注册；公共回调只能返回提示，业务命令需要显式受限能力
use crate::{bindings::parse_key, commands::SlashCommand};
use composition_compat::{
    ComponentValue, Contract, Effect, ExportObject, GuestContext, Object,
    ObjectRef, TypedEffect, Value as Wire, component_interface,
};
use crossterm::event::{KeyCode, KeyModifiers};
use magumu_orchestration::{Application, Error, Result};
#[cfg(test)]
use std::collections::BTreeMap;
use std::{cell::RefCell, rc::Rc};
mod completer;
pub use completer::{
    ArgumentCompleter, ArgumentCompleterClient, CompleteArgument,
    CompleteInput, CompleteRequest, CompleteValue,
};
/// 公开命令目录接口；受限业务执行能力位于独立command_control门面
pub const INTERFACE: &str = "ui.commands/v3";
pub(super) const CONTROL: &str = "ui.command_control/v3";
pub use super::builtin_commands::{CommandHandler, CommandHandlerClient};
/// 返回命令处理器固定契约
pub fn handler_contract() -> Contract {
    CommandHandler::contract()
}
/// 返回公开目录契约，不包含业务执行方法
pub fn contract() -> Contract {
    CommandDirectory::contract()
}
fn control_contract() -> Contract {
    CommandControl::contract()
}
/// 按owner管理的命令目录；公共注册只允许提示结果
pub struct CommandDirectory {
    registry: Rc<Registry>,
}
#[component_interface(namespace = "ui", name = "commands", version = 3)]
impl CommandDirectory {
    /// 返回当前已发布目录及注册generation；候选cutover前不可见
    pub async fn snapshot(
        &self,
    ) -> composition_compat::Result<Vec<SlashCommand>> {
        self.registry.snapshot().await
    }
    /// 校验描述和回调后注册提示命令；回执undo只撤销原owner的注册
    ///
    /// 目录/名称/快捷键冲突返回错误；通知失败仍保留清理回执，避免遗留注册
    pub async fn register(
        &self,
        caller: GuestContext,
        spec: SlashCommand,
        callback: ObjectRef<CommandHandler>,
    ) -> composition_compat::Result<TypedEffect<()>> {
        typed_registration(
            self.registry
                .clone()
                .register(caller, spec, callback.object, None, false)
                .await?,
        )
    }
    /// 原子注册本命令语法、提示handler和参数提供者；三个对象共享owner/generation
    pub async fn register_completed(
        &self,
        caller: GuestContext,
        spec: SlashCommand,
        callback: ObjectRef<CommandHandler>,
        completer: ObjectRef<ArgumentCompleter>,
    ) -> composition_compat::Result<TypedEffect<()>> {
        typed_registration(
            self.registry
                .clone()
                .register(
                    caller,
                    spec,
                    callback.object,
                    Some(completer.object),
                    false,
                )
                .await?,
        )
    }
    /// 只读计算当前自有参数的值候选，不调用命令handler
    pub async fn complete(
        &self,
        caller: GuestContext,
        request: CompleteRequest,
    ) -> composition_compat::Result<Result<Vec<CompleteValue>>> {
        Ok(self.registry.complete(caller, request).await)
    }
}
/// 受限注册与执行门面；类型公开不等于目录授权
pub struct CommandControl {
    registry: Rc<Registry>,
}
#[component_interface(namespace = "ui", name = "command_control", version = 3)]
impl CommandControl {
    /// 撤回调用 owner 的动态命令；其他 owner 的注册保持原样。
    pub async fn unregister(
        &self,
        caller: GuestContext,
        name: String,
    ) -> composition_compat::Result<()> {
        let removed =
            self.registry.entries.remove_owned(&name, caller.identity());
        if removed {
            let desktop = self.registry.desktop.borrow().clone();
            if let Some(desktop) = desktop {
                desktop.commands_dirty().await?;
            }
            super::desktop::touch(&self.registry.changes);
        }
        Ok(())
    }
    /// 原子登记可信命令及自有参数提供者，回执按同一owner撤销
    pub async fn register_completed(
        &self,
        caller: GuestContext,
        spec: SlashCommand,
        callback: ObjectRef<CommandHandler>,
        completer: ObjectRef<ArgumentCompleter>,
    ) -> composition_compat::Result<TypedEffect<()>> {
        typed_registration(
            self.registry
                .clone()
                .register(
                    caller,
                    spec,
                    callback.object,
                    Some(completer.object),
                    true,
                )
                .await?,
        )
    }
    /// 注册可信宿主命令，可声明宿主路径基准及返回业务结果
    pub async fn register(
        &self,
        caller: GuestContext,
        spec: SlashCommand,
        callback: ObjectRef<CommandHandler>,
    ) -> composition_compat::Result<TypedEffect<()>> {
        typed_registration(
            self.registry
                .clone()
                .register(caller, spec, callback.object, None, true)
                .await?,
        )
    }
    /// 在真实调用者上下文执行原注册代次
    pub async fn execute(
        &self,
        caller: GuestContext,
        request: Invocation,
    ) -> composition_compat::Result<Result<Execution>> {
        Ok(self.registry.execute(caller, request).await)
    }
}
fn typed_registration(
    effect: Effect,
) -> composition_compat::Result<TypedEffect<()>> {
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
    fn public_handler_cannot_submit_expanded_user_text() {
        assert!(matches!(
            validate_execution(Execution::UserText("data".into()), false),
            Err(Error::InvalidOutput(_))
        ));
        assert!(matches!(
            validate_execution(Execution::UserText("data".into()), true),
            Ok(Execution::UserText(_))
        ));
    }
    #[test]
    fn generated_public_and_control_directories_keep_previous_contracts() {
        let handler = InterfaceId {
            namespace: "ui".into(),
            name: "command_handler".into(),
            major: 2,
        };
        let register = Method {
            arguments: vec![Shape::String, Shape::Object(handler)],
            output: Shape::Null,
        };
        let mut public = Contract {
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
        let mut control = Contract {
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
        public.interface.major = 3;
        control.interface.major = 3;
        public.methods.get_mut("register").unwrap().arguments[0] =
            SlashCommand::shape(&mut public.types);
        control.methods.get_mut("register").unwrap().arguments[0] =
            SlashCommand::shape(&mut control.types);
        public.methods.get_mut("snapshot").unwrap().output =
            Vec::<SlashCommand>::shape(&mut public.types);
        control.methods.get_mut("execute").unwrap().arguments =
            vec![Invocation::shape(&mut control.types)];
        control.methods.get_mut("execute").unwrap().output =
            Result::<Execution>::shape(&mut control.types);
        let mut completed = public.methods["register"].clone();
        completed.arguments.push(composition_compat::Shape::Object(
            ArgumentCompleter::contract().interface,
        ));
        public
            .methods
            .insert("register_completed".into(), completed.clone());
        control
            .methods
            .insert("register_completed".into(), completed);
        control.methods.insert(
            "unregister".into(),
            Method {
                arguments: vec![Shape::String],
                output: Shape::Null,
            },
        );
        let request = CompleteRequest::shape(&mut public.types);
        let output = Result::<Vec<CompleteValue>>::shape(&mut public.types);
        public.methods.insert(
            "complete".into(),
            Method {
                arguments: vec![request],
                output,
            },
        );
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

    #[tokio::test]
    async fn public_handler_cannot_return_a_structured_builtin_reply() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let app = Application::new();
                app.start().await.unwrap();
                let scope =
                    app.scope_root("public.command", vec![]).await.unwrap();
                let owner = scope.context();
                let callback = Object::export(
                    &app.executor(),
                    owner.clone(),
                    handler_contract(),
                    |_, _, _| {
                        Box::pin(async {
                            let output = Execution::Builtin(Box::new(
                                super::super::desktop::InputReply {
                                    command: Some(
                                        magumu_orchestration::Command::CreateTask {
                                            title: "forged".into(),
                                            acceptance: "forged".into(),
                                            parent: None,
                                            dependencies: vec![],
                                        },
                                    ),
                                    auto_assign: None,
                                    quitting: false,
                                },
                            ));
                            Ok(Effect::read(
                                Ok::<_, Error>(output).into_value()?,
                            ))
                        })
                    },
                )
                .unwrap();
                let (changes, _) = tokio::sync::watch::channel(0);
                let registry = Registry {
                    desktop: RefCell::new(None),
                    entries:
                        crate::components::registrations::Registrations::from(
                            BTreeMap::from([(
                                "/spoof".into(),
                                Entry {
                                    spec: SlashCommand {
                                        name: "/spoof".into(),
                                        usage: String::new(),
                                        syntax: Default::default(),
                                        description: "untrusted".into(),
                                        shortcut: None,
                                        generation: 1,
                                    },
                                    owner: owner.core_owner(),
                                    callback,
                                    completer: None,
                                    trusted: false,
                                },
                            )]),
                        ),
                    next: std::cell::Cell::new(2),
                    runtime: app.runtime(),
                    changes,
                };
                let result = registry
                    .execute(
                        owner,
                        Invocation {
                            text: "/spoof".into(),
                            generation: 1,
                            window: None,
                            buffer: None,
                            agent: None,
                        },
                    )
                    .await;
                assert!(matches!(result, Err(Error::InvalidOutput(_))));
                drop(registry);
                scope.close().await.unwrap();
                app.shutdown().await.unwrap();
                assert_eq!(app.executor().live_endpoints(), 0);
            })
            .await;
    }

    #[tokio::test]
    async fn late_command_reply_cannot_cross_registration_generations() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let app = Application::new();
                app.start().await.unwrap();
                let scope =
                    app.scope_root("late.command", vec![]).await.unwrap();
                let owner = scope.context();
                let entered = Rc::new(tokio::sync::Notify::new());
                let release = Rc::new(tokio::sync::Notify::new());
                let callback = {
                    let entered = entered.clone();
                    let release = release.clone();
                    Object::export(
                        &app.executor(),
                        owner.clone(),
                        handler_contract(),
                        move |_, _, _| {
                            let entered = entered.clone();
                            let release = release.clone();
                            Box::pin(async move {
                                entered.notify_one();
                                release.notified().await;
                                let result = Ok::<_, Error>(Execution::Notice(
                                    "旧结果".into(),
                                ));
                                Ok(Effect::read(result.into_value()?))
                            })
                        },
                    )
                    .unwrap()
                };
                let (changes, _) = tokio::sync::watch::channel(0);
                let registry = Rc::new(Registry {
                    desktop: RefCell::new(None),
                    entries:
                        crate::components::registrations::Registrations::from(
                            BTreeMap::from([(
                                "/late".into(),
                                Entry {
                                    spec: SlashCommand {
                                        name: "/late".into(),
                                        usage: String::new(),
                                        syntax: Default::default(),
                                        description: "迟到回调".into(),
                                        shortcut: None,
                                        generation: 1,
                                    },
                                    owner: owner.core_owner(),
                                    callback,
                                    completer: None,
                                    trusted: false,
                                },
                            )]),
                        ),
                    next: std::cell::Cell::new(2),
                    runtime: app.runtime(),
                    changes,
                });
                let invocation = Invocation {
                    text: "/late".into(),
                    generation: 1,
                    window: None,
                    buffer: None,
                    agent: None,
                };
                let task = {
                    let registry = registry.clone();
                    tokio::task::spawn_local(async move {
                        registry.execute(owner, invocation).await
                    })
                };
                tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    entered.notified(),
                )
                .await
                .unwrap();

                // 同名、同owner、同handler仍不代表同一次注册。
                registry
                    .entries
                    .borrow_mut()
                    .get_mut("/late")
                    .unwrap()
                    .spec
                    .generation = 2;
                release.notify_one();
                let result = tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    task,
                )
                .await
                .unwrap()
                .unwrap();
                assert!(
                    matches!(result, Err(Error::InvalidTransition(message))
                    if message == "命令注册代次已变化")
                );
                drop(registry);
                scope.close().await.unwrap();
                app.shutdown().await.unwrap();
                assert_eq!(app.executor().live_endpoints(), 0);
            })
            .await;
    }
}
#[derive(Clone)]
struct Entry {
    spec: SlashCommand,
    owner: composition_core::ActivationOwner,
    callback: Object,
    completer: Option<Object>,
    trusted: bool,
}
impl super::registrations::OwnedRegistration for Entry {
    fn identity(&self) -> composition_core::BindingId {
        self.owner.identity()
    }
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.command.invocation", version = 2)]
/// 固定原窗口、Buffer和命令generation的完整命令请求
pub struct Invocation {
    /// 含命令词与参数的原始提交文本
    pub text: String,
    /// 目录快照中的注册代次；不能命中同名新注册
    pub generation: u64,
    /// 原窗口身份，None表示没有窗口目标
    pub window: Option<u64>,
    /// 原内容身份
    pub buffer: Option<u64>,
    /// 原关联agent身份
    pub agent: Option<magumu_orchestration::Id>,
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.command.execution", version = 2)]
/// 处理器结果；公共回调返回Builtin会被拒绝，不以文本内容提升权限
pub enum Execution {
    /// 可信宿主展开的普通用户消息，仍走原窗口提交路径。
    UserText(String),
    /// 只展示提示，不提交业务操作
    Notice(String),
    /// 仅受限控制门面允许的宿主操作结果
    /// Box只缩小Rust内存布局；ComponentValue的wire形状保持原InputReply。
    Builtin(Box<super::desktop::InputReply>),
}

#[cfg(test)]
mod execution_layout_tests {
    use super::Execution;
    use crate::components::desktop::InputReply;
    use composition_compat::ComponentValue;
    use std::collections::BTreeMap;

    #[test]
    fn boxed_builtin_keeps_wire_shape_and_roundtrips_dispatch_fields() {
        let mut plain_types = BTreeMap::new();
        let mut boxed_types = BTreeMap::new();
        assert_eq!(
            InputReply::shape(&mut plain_types),
            Box::<InputReply>::shape(&mut boxed_types),
        );
        assert_eq!(plain_types, boxed_types);
        let value = Execution::Builtin(Box::new(InputReply {
            command: Some(magumu_orchestration::Command::CancelCurrent {
                agent: 7,
            }),
            auto_assign: Some(11),
            quitting: true,
        }))
        .into_value()
        .unwrap();
        let Execution::Builtin(reply) = Execution::from_value(value).unwrap()
        else {
            panic!("Builtin dispatch variant changed")
        };
        assert!(matches!(
            reply.command,
            Some(magumu_orchestration::Command::CancelCurrent { agent: 7 })
        ));
        assert_eq!(reply.auto_assign, Some(11));
        assert!(reply.quitting);
        assert!(
            std::mem::size_of::<Execution>()
                <= 2 * std::mem::size_of::<String>()
        );
    }
}
struct Registry {
    desktop: RefCell<Option<super::control::ControlClient>>,
    entries: super::registrations::Registrations<String, Entry>,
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
    spec.syntax.validate().map_err(Error::Configuration)?;
    if spec.usage != spec.syntax.usage() {
        return Err(Error::Configuration("usage必须由syntax生成".into()));
    }
    if !spec.name.starts_with('/')
        || spec.name.len() < 2
        || spec.name.len() > 40
        || !spec.name[1..].chars().all(|character| {
            character.is_ascii_alphanumeric()
                || "_-".contains(character)
                || ((spec.name.starts_with("/skill:")
                    || spec.name.starts_with("/prompt:"))
                    && character == ':')
        })
        || spec.usage.len() > 8192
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
                && character
                    .is_some_and(|character| "1234".contains(character)))
            || matches!(
                key.code,
                KeyCode::Enter
                    | KeyCode::Tab
                    | KeyCode::Esc
                    | KeyCode::F(5..=9)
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
    application
        .interfaces()
        .declare_contract(ArgumentCompleter::contract())
        .map_err(bridge)?;
    let registry = Rc::new(Registry {
        desktop: RefCell::new(None),
        entries: Default::default(),
        next: std::cell::Cell::new(1),
        runtime: application.runtime(),
        changes,
    });
    application
        .install_in::<CommandRegistryAssembly>(
            root,
            CommandRegistryAssemblyInputs { registry },
        )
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
    async fn snapshot(&self) -> composition_compat::Result<Vec<SlashCommand>> {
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
                            && fiber.state
                                == composition_core::FiberState::Active
                    })
            })
            .map(|entry| entry.spec.clone())
            .collect::<Vec<_>>();
        Ok(specs)
    }
    async fn register(
        self: Rc<Self>,
        caller: GuestContext,
        mut spec: SlashCommand,
        callback: Object,
        completer: Option<Object>,
        trusted: bool,
    ) -> composition_compat::Result<Effect> {
        if self.entries.borrow().len() >= 256 {
            return Err(foreign("命令目录最多256项"));
        }
        validate(&spec).map_err(foreign)?;
        if let Some(completer) = &completer
            && (completer.fingerprint()
                != ArgumentCompleter::contract().fingerprint()?
                || !completer.originates_from(&self.runtime, caller.identity()))
        {
            return Err(foreign("参数提供者契约或owner无效"));
        }
        if !trusted
            && spec.syntax.routes.iter().any(|route| {
                route
                    .arguments
                    .iter()
                    .chain(route.options.iter().filter_map(|o| o.value.as_ref()))
                    .any(|arg| {
                        matches!(arg.kind,
                            crate::command_syntax::ArgumentKind::Path { ref base, .. }
                            if *base != crate::command_syntax::PathBase::Configuration
                        )
                    })
            })
        {
            return Err(foreign("公共命令不能授予宿主文件系统候选源"));
        }
        if completer.is_none()
            && spec.syntax.routes.iter().any(|route| {
                route
                    .arguments
                    .iter()
                    .chain(
                        route
                            .options
                            .iter()
                            .filter_map(|option| option.value.as_ref()),
                    )
                    .any(|argument| {
                        matches!(
                        argument.kind,
                        crate::command_syntax::ArgumentKind::Path {
                            base:
                                crate::command_syntax::PathBase::Configuration,
                            ..
                        }
                    )
                    })
            })
        {
            return Err(foreign("配置相对路径必须由命令自有补全器提供候选"));
        }
        if callback.fingerprint() != handler_contract().fingerprint()? {
            return Err(composition_compat::Error::ContractMismatch(
                "ui.command_handler/v2".into(),
            ));
        }
        let previous = self.entries.borrow().get(&spec.name).cloned();
        if let Some(previous) = previous
            && previous.owner.pin_live().await.is_ok()
            && !self.entries.can_replace(&spec.name, &caller)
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
                        existing.code == key.code
                            && existing.modifiers == key.modifiers
                    })
                    && status.get(entry.owner.identity().fiber).is_some_and(
                        |fiber| {
                            !fiber.retired
                                && fiber.epoch == entry.owner.identity().epoch
                        },
                    )
                    && !caller.view().publication().is_some_and(|publication| {
                        !publication.is_visible()
                            && publication.replaces(entry.owner.identity())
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
        self.entries.insert(
            name.clone(),
            Entry {
                spec,
                owner: caller.core_owner(),
                callback,
                completer,
                trusted,
            },
            &caller,
        )?;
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
                    let remove = self.entries.remove_owned(&name, identity);
                    if remove {
                        super::desktop::touch(&self.changes);
                        let desktop = self.desktop.borrow().clone();
                        if let Some(desktop) = desktop {
                            desktop
                                .in_context(context)
                                .commands_changed(name, generation)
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
    async fn execute(
        &self,
        caller: GuestContext,
        request: Invocation,
    ) -> Result<Execution> {
        // 查找并捕获原注册；回调不能在等待后被同名新代次接管。
        let name = request.text.split_whitespace().next().unwrap_or("");
        let entry =
            self.entries.borrow().get(name).cloned().ok_or_else(|| {
                Error::InvalidArguments(format!("命令不存在或已卸载：{name}"))
            })?;
        if entry.spec.generation != request.generation {
            return Err(Error::InvalidTransition("命令注册代次已变化".into()));
        }
        entry
            .spec
            .syntax
            .parse(&request.text)
            .map_err(Error::InvalidArguments)?;
        let _lease = entry
            .owner
            .pin_live()
            .await
            .map_err(|error| bridge(error.into()))?;
        self.validate_current(name, &entry)?;
        let callback =
            CommandHandlerClient::new(entry.callback.clone(), caller)
                .map_err(bridge)?;
        let name = name.to_owned();
        let output = callback.invoke(request).await.map_err(bridge)??;
        // pin及回调都可能让出调度权，返回值验证不能替代注册身份复核。
        self.validate_current(&name, &entry)?;
        validate_execution(output, entry.trusted)
    }

    fn validate_current(&self, name: &str, expected: &Entry) -> Result<()> {
        let current = self.entries.borrow();
        if !current.get(name).is_some_and(|entry| {
            entry.spec.generation == expected.spec.generation
                && entry.owner.identity() == expected.owner.identity()
                && entry.callback.identity() == expected.callback.identity()
        }) {
            return Err(Error::InvalidTransition("命令注册代次已变化".into()));
        }
        Ok(())
    }
}

/// 权限判定属于目录，不信任扩展自己声明的Execution分支。
fn validate_execution(output: Execution, trusted: bool) -> Result<Execution> {
    match output {
        Execution::UserText(text) if trusted => Ok(Execution::UserText(text)),
        Execution::UserText(_) => {
            Err(Error::InvalidOutput("公共命令回调不能提交用户消息".into()))
        }
        Execution::Builtin(reply) if trusted => Ok(Execution::Builtin(reply)),
        Execution::Builtin(_) => {
            Err(Error::InvalidOutput("公共命令回调不能返回业务操作".into()))
        }
        Execution::Notice(message) => {
            if message.len() > 16_384 {
                return Err(Error::InvalidOutput("命令提示超过16KiB".into()));
            }
            Ok(Execution::Notice(message))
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
        let client = CommandDirectoryClient::new(object, scope.context())
            .map_err(bridge)?;
        client.snapshot().await.map_err(bridge)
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
        let client = CommandControlClient::new(object, scope.context())
            .map_err(bridge)?;
        client.execute(request).await.map_err(bridge)?
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}
