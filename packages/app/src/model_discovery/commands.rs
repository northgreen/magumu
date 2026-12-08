//! 发现命令注册与补全；Provider 候选来自启动配置，按键不会请求 HTTP。
use composition_compat::{
    ExportObject, GuestContext, LocalExecutor, ObjectRef, component_interface,
};
use magumu_tui::components::{BufferClient, DesktopClient, command_registry};
use std::{path::PathBuf, rc::Rc};

#[derive(composition_host::Component)]
#[component(initialize = activate)]
struct Commands {
    #[inject]
    registry: command_registry::CommandDirectoryClient,
    #[inject]
    desktop: DesktopClient,
    #[input]
    application: magumu_run_controller::Application,
    #[input]
    providers: Vec<magumu_run_controller::ProviderConfig>,
    #[input]
    directory: PathBuf,
}
#[component_interface(
    namespace = "app",
    name = "model_discovery_commands",
    version = 1
)]
impl Commands {
    /// 就绪查询不联网。
    pub fn ready(&self) -> composition_compat::Result<()> {
        Ok(())
    }
}
struct Handler {
    application: magumu_run_controller::Application,
    providers: Vec<magumu_run_controller::ProviderConfig>,
    directory: PathBuf,
    buffer: BufferClient,
}
#[component_interface(namespace = "ui", name = "command_handler", version = 2)]
impl Handler {
    /// 显式 discover 才访问 Provider，其他输入只查缓存或报参数错误。
    pub async fn invoke(
        &self,
        request: command_registry::Invocation,
    ) -> composition_compat::Result<
        magumu_run_controller::Result<command_registry::Execution>,
    > {
        tracing::debug!(
            event = "model_discovery_command_started",
            "处理模型候选命令"
        );
        let tokens: Vec<_> = request.text.split_whitespace().collect();
        let (command, provider) = match tokens.as_slice() {
            ["/models"] => ("list", None),
            ["/models", action @ ("discover" | "list")] => (*action, None),
            ["/models", action @ ("discover" | "list"), provider] => {
                (*action, Some(*provider))
            }
            _ => {
                return Ok(Err(
                    magumu_run_controller::Error::InvalidArguments(
                        "/models list|discover [provider]".into(),
                    ),
                ));
            }
        };
        let text = match super::execute(
            &self.application,
            &self.providers,
            &self.directory,
            command,
            provider,
        )
        .await
        {
            Ok(text) => text,
            Err(error) => return Ok(Err(error)),
        };
        let revision = self.buffer.revision().await?;
        self.buffer.update(revision, text).await?;
        self.buffer.open(true).await?;
        Ok(Ok(command_registry::Execution::Notice(
            "模型候选视图已更新".into(),
        )))
    }
}
fn syntax(
    providers: &[magumu_run_controller::ProviderConfig],
) -> magumu_tui::command_syntax::CommandSyntax {
    use magumu_tui::command_syntax::{
        ArgumentKind, ArgumentSpec, CommandSyntax, Route,
    };
    let names: Vec<_> = providers
        .iter()
        .filter(|p| p.discovery.is_some())
        .map(|p| p.name.clone())
        .collect();
    let mut arguments = vec![
        ArgumentSpec::required(
            "操作",
            ArgumentKind::Enum(vec!["list".into(), "discover".into()]),
        )
        .optional(),
    ];
    // 没有启用发现的Provider时仍注册离线list；空Enum是无效命令契约。
    if !names.is_empty() {
        arguments.push(
            ArgumentSpec::required("Provider", ArgumentKind::Enum(names))
                .optional(),
        );
    }
    CommandSyntax {
        routes: vec![Route {
            arguments,
            ..Default::default()
        }],
    }
}
async fn activate(
    instance: Commands,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Commands> {
    let attached = instance
        .desktop
        .attach("app.model-discovery".into(), "模型发现候选".into())
        .await?;
    let buffer = BufferClient::new(attached.object, owner.clone())?;
    let handler = Rc::new(Handler {
        application: instance.application.clone(),
        providers: instance.providers.clone(),
        directory: instance.directory.clone(),
        buffer,
    })
    .export(&executor, owner)?;
    let syntax = syntax(&instance.providers);
    instance
        .registry
        .register(
            magumu_tui::SlashCommand {
                name: "/models".into(),
                usage: syntax.usage(),
                syntax,
                description: "查看本地待配置候选；显式discover刷新".into(),
                shortcut: None,
                generation: 0,
            },
            ObjectRef::new(handler)?,
        )
        .await?;
    Ok(instance)
}
/// 在 UI owner 下装配命令；构造时只读旧缓存，不创建 HTTP 连接。
pub async fn install(
    application: &magumu_run_controller::Application,
    owner: &GuestContext,
    providers: Vec<magumu_run_controller::ProviderConfig>,
    directory: PathBuf,
) -> magumu_run_controller::Result<()> {
    // 启动读取用于检查旧缓存；不因缓存缺失请求网络。
    for provider in providers.iter().filter(|p| p.discovery.is_some()) {
        let _ = magumu_run_controller::discovery::cache::load(
            &directory, provider,
        )?;
    }
    application
        .install_in::<Commands>(
            owner,
            CommandsInputs {
                application: application.clone(),
                providers,
                directory,
            },
        )
        .await
        .map_err(|error| {
            magumu_run_controller::Error::Protocol(error.to_string())
        })?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_discovery_provider_keeps_a_valid_offline_command() {
        let declaration = syntax(&[]);
        declaration.validate().unwrap();
        assert_eq!(declaration.routes[0].arguments.len(), 1);
        assert!(declaration.usage().contains("list|discover"));
    }
}
