//! 默认命令集只负责注册，不直接拥有Desktop或业务状态
use super::{
    command_registry as registry,
    control::{CommandInput, INTERFACE as DESKTOP_CONTROL},
    desktop::InputReply,
};
use composition_compat::{
    Contract, Effect, GuestContext, InterfaceId, Method, Object, Shape, Value as Wire,
};
use next_agent::{Application, Command, Error, Result};
use std::collections::BTreeMap;
fn contract() -> Contract {
    Contract {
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
            move |owner, executor| {
                Box::pin(async move {
                    let registry = owner.require_object(registry::CONTROL).await?;
                    let control = owner.require_object(DESKTOP_CONTROL).await?;
                    let handler = Object::export(
                        &executor,
                        owner.clone(),
                        registry::handler_contract(),
                        move |context, _, mut args| {
                            let control = control.clone();
                            Box::pin(async move {
                                let Wire::String(input) = args.remove(0) else {
                                    unreachable!()
                                };
                                let invocation: registry::Invocation =
                                    serde_json::from_str(&input).map_err(foreign)?;
                                let command = load_file_command(&invocation.text).await;
                                let output = match command {
                                    Ok(Some(command)) => {
                                        serde_json::to_string(&Ok::<_, Error>(InputReply {
                                            command: Some(command),
                                            auto_assign: None,
                                            quitting: false,
                                        }))
                                        .map_err(foreign)?
                                    }
                                    Ok(None) => {
                                        let request = CommandInput {
                                            buffer: invocation.buffer,
                                            text: invocation.text,
                                            window: invocation.window,
                                            agent: invocation.agent,
                                        };
                                        let Wire::String(output) = control
                                            .invoke(
                                                &context,
                                                "command",
                                                vec![Wire::String(
                                                    serde_json::to_string(&request)
                                                        .map_err(foreign)?,
                                                )],
                                            )
                                            .await?
                                        else {
                                            return Err(foreign("Desktop命令返回错误类型"));
                                        };
                                        output
                                    }
                                    Err(error) => {
                                        serde_json::to_string(&Err::<InputReply, _>(error))
                                            .map_err(foreign)?
                                    }
                                };
                                Ok(Effect::read(Wire::String(output)))
                            })
                        },
                    )?;
                    for spec in crate::commands::builtins() {
                        registry
                            .invoke(
                                &owner,
                                "register",
                                vec![
                                    Wire::String(serde_json::to_string(&spec).map_err(foreign)?),
                                    Wire::Object(handler.clone()),
                                ],
                            )
                            .await?;
                    }
                    Object::export(&executor, owner, contract(), move |_, _, _| {
                        Box::pin(async { Ok(Effect::read(Wire::Null)) })
                    })
                })
            },
        )
        .await
        .map_err(bridge)?;
    Ok(())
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
