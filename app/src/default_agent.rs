//! 显式按默认角色创建的可信用户命令；复用现有创建与模型选择路径。
use composition_compat::{
    ExportObject, GuestContext, LocalExecutor, ObjectRef, component_interface,
};
use magumu_agent::{Application, Client, Command, Error, Result};
use magumu_tui::{command_syntax::*, components::command_registry};
use std::{path::PathBuf, rc::Rc};

#[derive(composition_host::Component)]
#[component(initialize = activate)]
struct DefaultAgentCommands {
    #[inject]
    registry: command_registry::CommandDirectoryClient,
    #[input]
    client: Client,
    #[input]
    role: String,
    #[input]
    workspace: PathBuf,
}
#[component_interface(namespace = "app", name = "default_agent_commands", version = 1)]
impl DefaultAgentCommands {
    /// 查询注册就绪；创建操作仅由显式命令触发。
    pub fn ready(&self) -> composition_compat::Result<()> {
        Ok(())
    }
}
struct Handler {
    client: Client,
    role: String,
    workspace: PathBuf,
}
fn syntax() -> CommandSyntax {
    let model = ArgumentKind::Entity(Entity::Model);
    CommandSyntax {
        routes: vec![Route {
            arguments: vec![
                ArgumentSpec::required("名称", ArgumentKind::Text),
                ArgumentSpec::required("模型", model).optional(),
            ],
            ..Default::default()
        }],
    }
}
#[component_interface(namespace = "ui", name = "command_handler", version = 2)]
impl Handler {
    /// 保留协调器的角色、模型和工作区校验；没有历史角色改写。
    pub async fn invoke(
        &self,
        request: command_registry::Invocation,
    ) -> composition_compat::Result<Result<command_registry::Execution>> {
        Ok(self.create(&request.text).await.map(|id| {
            command_registry::Execution::Notice(format!(
                "已按默认角色 {} 创建 agent {id}",
                self.role
            ))
        }))
    }
}
impl Handler {
    async fn create(&self, text: &str) -> Result<magumu_agent::Id> {
        syntax().parse(text).map_err(Error::InvalidArguments)?;
        let tokens = tokenize(text);
        if tokens.first().is_none_or(|t| t.value != "/agent-default") {
            let usage = "/agent-default 名称 [模型]";
            return Err(Error::InvalidArguments(usage.into()));
        }
        let model = tokens.get(2).map(|t| t.value.clone()).unwrap_or_default();
        self.client
            .command(Command::CreateAgent {
                name: tokens[1].value.clone(),
                role: self.role.clone(),
                model,
                workspace: self.workspace.clone(),
            })
            .await
    }
}
async fn activate(
    instance: DefaultAgentCommands,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<DefaultAgentCommands> {
    let handler = Rc::new(Handler {
        client: instance.client.clone(),
        role: instance.role.clone(),
        workspace: instance.workspace.clone(),
    })
    .export(&executor, owner)?;
    let syntax = syntax();
    instance
        .registry
        .register(
            magumu_tui::SlashCommand {
                name: "/agent-default".into(),
                usage: syntax.usage(),
                syntax,
                description: "按配置默认角色创建 agent；省略模型沿用默认模型".into(),
                shortcut: None,
                generation: 0,
            },
            ObjectRef::new(handler)?,
        )
        .await?;
    Ok(instance)
}
/// 将命令注册绑定到 UI owner；默认角色由已校验配置冻结。
/// 工作区沿用应用启动工作区，显式角色仍使用原 /agent 命令。
pub async fn install(
    application: &Application,
    owner: &GuestContext,
    client: Client,
    role: String,
    workspace: PathBuf,
) -> Result<()> {
    application
        .install_in::<DefaultAgentCommands>(
            owner,
            DefaultAgentCommandsInputs {
                client,
                role,
                workspace,
            },
        )
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?;
    Ok(())
}
