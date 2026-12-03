//! 可信语言命令只持控制客户端；扩展仍通过公开只读/自有登记接口访问。
use super::{LocaleControlClient, LocaleServiceClient};
use crate::{SlashCommand, command_syntax::*, components::command_registry};
use composition_compat::component_interface;
use composition_compat::{
    ExportObject, GuestContext, LocalExecutor, ObjectRef,
};
use composition_host::{Application, Component};
use magumu_i18n::{Argument, Locale, Message};
use magumu_orchestration::{Error, Result};
use std::{collections::BTreeMap, rc::Rc};

#[derive(Component)]
#[component(initialize = activate)]
struct Commands {
    #[inject]
    registry: command_registry::CommandDirectoryClient,
    #[inject]
    control: LocaleControlClient,
    #[inject]
    reader: LocaleServiceClient,
}

#[component_interface(namespace = "ui", name = "locale_commands", version = 1)]
impl Commands {
    /// 安装只注册命令，不切换语言或产生业务请求。
    pub fn ready(&self) -> composition_compat::Result<()> {
        Ok(())
    }
}

struct Handler {
    control: LocaleControlClient,
    reader: LocaleServiceClient,
}

#[component_interface(namespace = "ui", name = "command_handler", version = 2)]
impl Handler {
    /// 接受明确提交的语言命令；候选补全不会走这里。
    pub async fn invoke(
        &self,
        request: command_registry::Invocation,
    ) -> composition_compat::Result<Result<command_registry::Execution>> {
        Ok(self.run(&request.text).await)
    }
}

impl Handler {
    async fn run(&self, input: &str) -> Result<command_registry::Execution> {
        syntax().parse(input).map_err(Error::InvalidArguments)?;
        let words = tokenize(input);
        if words.first().is_none_or(|token| token.value != "/language") {
            return Err(Error::InvalidArguments(
                "/language [zh-CN|en-US]".into(),
            ));
        }
        let mut status = self
            .control
            .status()
            .await
            .map_err(bridge)?
            .map_err(localization_error)?;
        let id = if let Some(language) = words.get(1) {
            let language = match language.value.as_str() {
                "zh-CN" => Locale::Chinese,
                "en-US" => Locale::English,
                _ => {
                    return Err(Error::InvalidArguments(
                        "/language [zh-CN|en-US]".into(),
                    ));
                }
            };
            status.revision = self
                .control
                .select(status.revision, language)
                .await
                .map_err(bridge)?
                .map_err(localization_error)?;
            status.language = language;
            "language-selected"
        } else {
            "language-current"
        };
        let message = Message {
            namespace: "ui".into(),
            id: id.into(),
            arguments: BTreeMap::from([
                (
                    "language".into(),
                    Argument::Text(status.language.as_str().into()),
                ),
                (
                    "revision".into(),
                    Argument::Text(status.revision.to_string()),
                ),
            ]),
        };
        let formatted = self
            .reader
            .format(message)
            .await
            .map_err(bridge)?
            .map_err(localization_error)?;
        Ok(command_registry::Execution::Notice(formatted.text))
    }
}

fn syntax() -> CommandSyntax {
    CommandSyntax {
        routes: vec![Route {
            arguments: vec![
                ArgumentSpec::required(
                    "language",
                    ArgumentKind::Enum(vec!["zh-CN".into(), "en-US".into()]),
                )
                .optional(),
            ],
            ..Default::default()
        }],
    }
}

async fn activate(
    instance: Commands,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Commands> {
    let handler = Rc::new(Handler {
        control: instance.control.clone(),
        reader: instance.reader.clone(),
    })
    .export(&executor, owner)?;
    instance
        .registry
        .register(
            SlashCommand {
                name: "/language".into(),
                usage: syntax().usage(),
                syntax: syntax(),
                description: "查看或切换界面语言，不修改模型提示词".into(),
                shortcut: None,
                generation: 0,
            },
            ObjectRef::new(handler)?,
        )
        .await?;
    Ok(instance)
}

pub(crate) async fn install(
    application: &Application,
    owner: &GuestContext,
) -> Result<()> {
    application
        .install_in::<Commands>(owner, CommandsInputs {})
        .await
        .map_err(bridge)?;
    Ok(())
}

fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(error.to_string())
}

fn localization_error(error: magumu_i18n::Error) -> Error {
    Error::InvalidArguments(error.to_string())
}
