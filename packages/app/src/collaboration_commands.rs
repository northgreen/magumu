//! 群命令解析与受管 UI 调用；窗口、选择和业务快照由 TUI 拥有。
#[cfg(test)]
mod live_tests;
#[cfg(test)]
mod registration_tests;
#[cfg(test)]
mod tests;

use composition_compat::{
    ExportObject, GuestContext, LocalExecutor, ObjectRef, component_interface,
};
use magumu_run_controller::Application;
use magumu_session_api::command_syntax::{
    ArgumentKind, ArgumentSpec, CommandSyntax, Route,
};
use magumu_session_api::{Error, Id, Result};
use magumu_tui::components::{
    command_registry, group_control::GroupControlClient,
};

#[derive(composition_host::Component)]
#[component(initialize = activate)]
struct CollaborationCommands {
    #[inject]
    registry: command_registry::CommandDirectoryClient,
    #[inject]
    groups: GroupControlClient,
}

#[component_interface(
    namespace = "app",
    name = "collaboration_commands",
    version = 1
)]
impl CollaborationCommands {
    /// 群命令已挂接到所属生命周期。
    pub fn ready(&self) -> composition_compat::Result<()> {
        Ok(())
    }
}

struct Handler {
    groups: GroupControlClient,
}

#[derive(Debug, PartialEq, Eq)]
enum Request {
    List,
    Create,
    Open(Id),
    OpenNamed(String),
}

fn invalid(message: impl ToString) -> Error {
    Error::InvalidArguments(message.to_string())
}

fn syntax() -> CommandSyntax {
    CommandSyntax {
        routes: vec![
            Route {
                arguments: vec![ArgumentSpec::required(
                    "create",
                    ArgumentKind::Literal("create".into()),
                )],
                ..Default::default()
            },
            Route {
                arguments: vec![
                    ArgumentSpec::required(
                        "正整数ID或名称",
                        ArgumentKind::Text,
                    )
                    .optional(),
                ],
                ..Default::default()
            },
        ],
    }
}

/// 使用公共 Lexer 解码一个名称，保留引号内的中文与空格。
fn parse_request(text: &str) -> Result<Request> {
    let parsed = syntax().parse(text).map_err(invalid)?;
    if parsed.name != "/group" {
        return Err(invalid("请输入 /group"));
    }
    let Some(argument) = parsed.arguments.first() else {
        return Ok(Request::List);
    };
    let value = &argument.value;
    if value == "create" {
        return Ok(Request::Create);
    }
    if value.is_empty() || value.starts_with(['{', '[']) {
        return Err(invalid(
            "请输入群名称或正整数 ID；创建群使用 /group create",
        ));
    }
    if value.bytes().all(|byte| byte.is_ascii_digit()) {
        let id = value
            .parse::<Id>()
            .map_err(|_| invalid("群 ID 须为正十进制整数，且在 u64 范围内"))?;
        return if id > 0 {
            Ok(Request::Open(id))
        } else {
            Err(invalid("群 ID 须为正十进制整数"))
        };
    }
    if value
        .starts_with(|ch: char| ch.is_ascii_digit() || ch == '+' || ch == '-')
        && value.parse::<f64>().is_ok()
    {
        return Err(invalid("群 ID 须为正十进制整数"));
    }
    Ok(Request::OpenNamed(value.clone()))
}

#[component_interface(namespace = "ui", name = "command_handler", version = 2)]
impl Handler {
    /// 等待主线程接受窗口请求后返回通知，业务错误保持原类型。
    pub async fn invoke(
        &self,
        invocation: command_registry::Invocation,
    ) -> composition_compat::Result<Result<command_registry::Execution>> {
        let request = match parse_request(&invocation.text) {
            Ok(request) => request,
            Err(error) => return Ok(Err(error)),
        };
        let (result, notice) = match request {
            Request::List => (self.groups.list().await?, "群列表已打开"),
            Request::Create => {
                (self.groups.create().await?, "创建群表单已打开")
            }
            Request::Open(id) => (self.groups.open(id).await?, "群窗口已打开"),
            Request::OpenNamed(name) => {
                (self.groups.open_named(name).await?, "群名称查找已打开")
            }
        };
        Ok(result.map(|()| command_registry::Execution::Notice(notice.into())))
    }
}

fn command() -> magumu_tui::SlashCommand {
    let syntax = syntax();
    magumu_tui::SlashCommand {
        name: "/group".into(),
        usage: syntax.usage(),
        syntax,
        description: concat!(
            "打开群列表；/group create 创建群；/group 正整数ID或名称 打开群。",
            "含空格名称用引号包裹，重名时在列表中选择"
        )
        .into(),
        shortcut: None,
        generation: 0,
    }
}

async fn activate(
    instance: CollaborationCommands,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<CollaborationCommands> {
    let handler = std::rc::Rc::new(Handler {
        groups: instance.groups.clone(),
    })
    .export(&executor, owner)?;
    instance
        .registry
        .register(command(), ObjectRef::new(handler)?)
        .await?;
    Ok(instance)
}

/// 在所属生命周期内装配简洁群命令。
pub async fn install(
    application: &Application,
    owner: &GuestContext,
) -> Result<()> {
    application
        .install_in::<CollaborationCommands>(
            owner,
            CollaborationCommandsInputs {},
        )
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?;
    Ok(())
}
