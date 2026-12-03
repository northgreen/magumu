//! 默认命令集只负责注册，不直接拥有Desktop或业务状态
use super::{
    command_registry as registry, control::CommandInput, desktop::InputReply,
};
use composition_compat::{
    ExportObject, GuestContext, LocalExecutor, ObjectRef, component_interface,
};
use magumu_orchestration::{Application, Command, Error, Result};
use std::rc::Rc;
mod theme;
#[derive(composition_host::Component)]
#[component(initialize=activate)]
struct BuiltinCommands {
    #[input]
    application: Application,
    #[inject]
    directory: registry::CommandControlClient,
    #[inject]
    control: super::control::ControlClient,
    #[inject]
    theme: super::appearance::ThemeManagerClient,
    #[inject]
    permission:
        magumu_orchestration::components::policy::PermissionControlClient,
}
#[component_interface(namespace = "ui", name = "builtin_commands", version = 1)]
impl BuiltinCommands {
    pub fn ready(&self) -> composition_compat::Result<()> {
        Ok(())
    }
}
#[cfg(test)]
fn contract() -> composition_compat::Contract {
    BuiltinCommands::contract()
}
/// 宿主内置命令处理器；业务控制和主题管理能力只由可信装配器注入
pub struct CommandHandler {
    application: Application,
    control: super::control::ControlClient,
    theme: super::appearance::ThemeManagerClient,
    permission:
        magumu_orchestration::components::policy::PermissionControlClient,
}
#[component_interface(namespace = "ui", name = "command_handler", version = 2)]
impl CommandHandler {
    /// 在原调用上下文处理明确提交文本，返回受限Builtin或具体业务错误
    ///
    /// /theme使用统一管理权威，文件加载先完成读取，业务提交仍交协调器确认
    pub async fn invoke(
        &self,
        context: GuestContext,
        invocation: registry::Invocation,
    ) -> composition_compat::Result<Result<registry::Execution>> {
        let words = invocation.text.split_whitespace().collect::<Vec<_>>();
        if matches!(
            words.first(),
            Some(&"/yolo" | &"/approve" | &"/permission")
        ) {
            let permission = self.permission.in_context(context.clone());
            match permission
                .prepare(invocation.text.clone(), invocation.agent)
                .await?
            {
                Ok(Some(command)) => {
                    return Ok(Ok(registry::Execution::Builtin(Box::new(
                        InputReply {
                            command: Some(command),
                            auto_assign: None,
                            quitting: false,
                        },
                    ))));
                }
                Err(error) => return Ok(Err(error)),
                Ok(None) => {}
            }
            if matches!(words.first(), Some(&"/yolo" | &"/approve")) {
                // 权限所有者已完成语法与变更判定；只读页复用唯一UI显示投影。
                let reply = self
                    .control
                    .in_context(context)
                    .command(CommandInput {
                        buffer: invocation.buffer,
                        text: invocation.text,
                        window: invocation.window,
                        agent: invocation.agent,
                    })
                    .await?;
                return Ok(reply.map(|reply| {
                    registry::Execution::Builtin(Box::new(reply))
                }));
            }
            return Ok(permission
                .execute(invocation.text, invocation.agent)
                .await?
                .map(registry::Execution::Notice));
        }
        if words.starts_with(&["/inspect", "instructions"]) {
            let reload = match words.as_slice() {
                ["/inspect", "instructions"] => false,
                ["/inspect", "instructions", "reload"] => true,
                _ => {
                    return Ok(Err(Error::InvalidArguments(
                        "/inspect instructions [reload]".into(),
                    )));
                }
            };
            return self.inspect_instructions(context, reload).await;
        }
        if invocation.text.split_whitespace().next() == Some("/theme") {
            return theme::invoke(
                &self.theme.in_context(context),
                &invocation.text,
            )
            .await;
        }
        match load_file_command(&invocation.text).await {
            Ok(Some(command)) => {
                Ok(Ok(registry::Execution::Builtin(Box::new(InputReply {
                    command: Some(command),
                    auto_assign: None,
                    quitting: false,
                }))))
            }
            Ok(None) => {
                let request = CommandInput {
                    buffer: invocation.buffer,
                    text: invocation.text,
                    window: invocation.window,
                    agent: invocation.agent,
                };
                let reply =
                    self.control.in_context(context).command(request).await?;
                Ok(reply
                    .map(|reply| registry::Execution::Builtin(Box::new(reply))))
            }
            Err(error) => Ok(Err(error)),
        }
    }
}
impl CommandHandler {
    /// 来源服务在Desktop就绪后装配；延迟获取仅限这一条宿主能力。
    /// 查找Scope不替换命令caller，实际调用和资源记账仍归原调用上下文。
    async fn inspect_instructions(
        &self,
        caller: GuestContext,
        reload: bool,
    ) -> composition_compat::Result<Result<registry::Execution>> {
        let name = "application.instruction_inspector/v1";
        let scope = self
            .application
            .scope_root("ui.instructions.lookup", vec![name.into()])
            .await?;
        let result = self.call_inspector(&scope, caller, reload).await;
        scope.close().await?;
        result
    }

    async fn call_inspector(
        &self,
        scope: &composition_host::Scope,
        caller: GuestContext,
        reload: bool,
    ) -> composition_compat::Result<Result<registry::Execution>> {
        let object = scope
            .require("application.instruction_inspector/v1")
            .await?;
        let inspector =
            super::instruction_inspector::InstructionInspectorClient::new(
                object, caller,
            )?;
        Ok(inspector
            .inspect(reload)
            .await?
            .map(registry::Execution::Notice))
    }
}

fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("默认命令组件：{error}"))
}
pub(super) async fn install(
    application: &Application,
    root: &GuestContext,
) -> Result<()> {
    application
        .install_in::<BuiltinCommands>(
            root,
            BuiltinCommandsInputs {
                application: application.clone(),
            },
        )
        .await
        .map_err(bridge)?;
    Ok(())
}
async fn activate(
    instance: BuiltinCommands,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<BuiltinCommands> {
    let control = instance.control.clone();
    let handler = Rc::new(CommandHandler {
        application: instance.application.clone(),
        control,
        theme: instance.theme.clone(),
        permission: instance.permission.clone(),
    })
    .export(&executor, owner.clone())?;
    let completer = Rc::new(theme::ThemeCompleter {
        theme: instance.theme.clone(),
    })
    .export(&executor, owner.clone())?;
    for spec in crate::commands::builtins() {
        if matches!(spec.name.as_str(), "/yolo" | "/approve" | "/permission") {
            continue;
        }
        if spec.name == "/theme" {
            instance
                .directory
                .register_completed(
                    spec,
                    ObjectRef::new(handler.clone())?,
                    ObjectRef::new(completer.clone())?,
                )
                .await?;
            continue;
        }
        instance
            .directory
            .register(spec, ObjectRef::new(handler.clone())?)
            .await?;
    }
    for descriptor in instance.permission.commands().await? {
        let spec = crate::commands::SlashCommand {
            name: descriptor.name,
            usage: descriptor.syntax.usage(),
            syntax: descriptor.syntax,
            description: descriptor.description,
            shortcut: None,
            generation: 0,
        };
        instance
            .directory
            .register(spec, ObjectRef::new(handler.clone())?)
            .await?;
    }
    Ok(instance)
}

async fn load_file_command(text: &str) -> Result<Option<Command>> {
    let tokens = crate::command_syntax::tokenize(text);
    let mut words = tokens.iter().map(|token| token.value.as_str());
    let name = words.next().unwrap_or("");
    if !matches!(name, "/role" | "/load") {
        return Ok(None);
    }
    let path = words.next().ok_or_else(|| {
        Error::InvalidArguments(format!("{name} 配置文件路径"))
    })?;
    let content = read(path.as_ref()).await?;
    if name == "/load" {
        return Ok(Some(Command::LoadLua(serde_json::from_str(&content)?)));
    }
    let mut role: magumu_orchestration::Role = serde_json::from_str(&content)?;
    if let Some(file) = &role.system_prompt_file {
        let path = std::path::Path::new(path)
            .parent()
            .unwrap_or(std::path::Path::new("."))
            .join(file);
        role.system_prompt = read(&path).await?;
    }
    role.validate()?;
    Ok(Some(Command::UpdateRole(role)))
}
async fn read(path: &std::path::Path) -> Result<String> {
    if !tokio::fs::metadata(path).await?.is_file() {
        return Err(Error::Configuration("命令配置必须为常规文件".into()));
    }
    use tokio::io::AsyncReadExt;
    let mut file = tokio::fs::File::open(path).await?.take(2_097_153);
    let mut text = String::new();
    file.read_to_string(&mut text).await?;
    if text.len() > 2_097_152 {
        return Err(Error::Configuration("命令配置/提示词文件超过2MiB".into()));
    }
    Ok(text)
}
#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{Contract, InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn generated_builtin_and_handler_keep_previous_contracts() {
        let previous = Contract {
            interface: InterfaceId {
                namespace: "ui".into(),
                name: "builtin_commands".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "ready".into(),
                Method {
                    arguments: vec![],
                    output: Shape::Null,
                },
            )]),
        };
        let mut handler = Contract {
            interface: InterfaceId {
                namespace: "ui".into(),
                name: "command_handler".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "invoke".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::String,
                },
            )]),
        };
        use composition_compat::ComponentValue;
        handler.interface.major = 2;
        handler.methods.get_mut("invoke").unwrap().arguments =
            vec![registry::Invocation::shape(&mut handler.types)];
        handler.methods.get_mut("invoke").unwrap().output =
            Result::<registry::Execution>::shape(&mut handler.types);
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
        assert_eq!(
            CommandHandler::contract().fingerprint().unwrap(),
            handler.fingerprint().unwrap()
        );
    }
}
