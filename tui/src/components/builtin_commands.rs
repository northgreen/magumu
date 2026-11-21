//! 默认命令集只负责注册，不直接拥有Desktop或业务状态
use super::{
    command_registry as registry,
    control::{CommandInput, INTERFACE as DESKTOP_CONTROL},
    desktop::InputReply,
};
use composition_compat::{
    Contract, ExportObject, GuestContext, LocalExecutor, Object, ObjectRef, component_interface,
};
use next_agent::{Application, Command, Error, Result};
use std::rc::Rc;
struct BuiltinCommands;
#[component_interface(namespace = "ui", name = "builtin_commands", version = 1)]
impl BuiltinCommands {
    pub fn ready(&self) -> composition_compat::Result<()> {
        Ok(())
    }
}
fn contract() -> Contract {
    BuiltinCommands::contract()
}
pub struct CommandHandler {
    control: super::control::ControlClient,
}
#[component_interface(namespace = "ui", name = "command_handler", version = 1)]
impl CommandHandler {
    pub async fn invoke(
        &self,
        context: GuestContext,
        input: String,
    ) -> composition_compat::Result<String> {
        let invocation: registry::Invocation = serde_json::from_str(&input).map_err(foreign)?;
        match load_file_command(&invocation.text).await {
            Ok(Some(command)) => serde_json::to_string(&Ok::<_, Error>(InputReply {
                command: Some(command),
                auto_assign: None,
                quitting: false,
            }))
            .map_err(foreign),
            Ok(None) => {
                let request = CommandInput {
                    buffer: invocation.buffer,
                    text: invocation.text,
                    window: invocation.window,
                    agent: invocation.agent,
                };
                self.control
                    .in_context(context)
                    .command(serde_json::to_string(&request).map_err(foreign)?)
                    .await
            }
            Err(error) => serde_json::to_string(&Err::<InputReply, _>(error)).map_err(foreign),
        }
    }
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::InvalidOperation(error.to_string())
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("默认命令组件：{error}"))
}
pub(super) async fn install(application: &Application, root: &GuestContext) -> Result<()> {
    application
        .provide_in(
            root,
            contract(),
            vec![registry::CONTROL.into(), DESKTOP_CONTROL.into()],
            move |owner, executor| Box::pin(activate(owner, executor)),
        )
        .await
        .map_err(bridge)?;
    Ok(())
}
async fn activate(
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Object> {
    let directory = owner.require_object(registry::CONTROL).await?;
    let directory = registry::CommandControlClient::new(directory, owner.clone())?;
    let control = owner.require_object(DESKTOP_CONTROL).await?;
    let control = super::control::ControlClient::new(control, owner.clone())?;
    let handler = Rc::new(CommandHandler { control }).export(&executor, owner.clone())?;
    for spec in crate::commands::builtins() {
        directory
            .register(
                serde_json::to_string(&spec).map_err(foreign)?,
                ObjectRef::new(handler.clone())?,
            )
            .await?;
    }
    Rc::new(BuiltinCommands).export(&executor, owner)
}
async fn load_file_command(text: &str) -> Result<Option<Command>> {
    let mut words = text.split_whitespace();
    let name = words.next().unwrap_or("");
    if !matches!(name, "/role" | "/load") {
        return Ok(None);
    }
    let path = words
        .next()
        .ok_or_else(|| Error::InvalidArguments(format!("{name} 配置文件路径")))?;
    let content = read(path.as_ref()).await?;
    if name == "/load" {
        return Ok(Some(Command::LoadLua(serde_json::from_str(&content)?)));
    }
    let mut role: next_agent::Role = serde_json::from_str(&content)?;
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
    use composition_compat::{InterfaceId, Method, Shape};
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
        let handler = Contract {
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
