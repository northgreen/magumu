//! 来源命令复用全局命令目录和普通 Buffer；不绕过快捷键/窗口框架。
//!
//! 注入 SourceService、命令目录与 Desktop；Buffer 归命令组件而非短调用 Scope
//! 配置状态来自启动清单，指令代次来自 Store；错误时不覆盖旧展示内容
use super::service::{self, SourceServiceClient};
use composition_compat::{
    ExportObject, GuestContext, LocalExecutor, ObjectRef, component_interface,
};
use next_tui::components::{BufferClient, DesktopClient, command_registry};
use std::rc::Rc;

#[derive(composition_host::Component)]
#[component(initialize = activate)]
struct SourceCommands {
    #[inject]
    sources: SourceServiceClient,
    #[inject]
    registry: command_registry::CommandDirectoryClient,
    #[inject]
    desktop: DesktopClient,
}
#[component_interface(namespace = "app", name = "source_commands", version = 1)]
impl SourceCommands {
    /// 初始化注册完成后提供的就绪方法，无来源读取副作用
    pub fn ready(&self) -> composition_compat::Result<()> {
        Ok(())
    }
}
struct SourceHandler {
    sources: SourceServiceClient,
    buffer: BufferClient,
}
#[component_interface(namespace = "ui", name = "command_handler", version = 2)]
impl SourceHandler {
    /// 显式来源命令才读取服务；重载失败作为业务错误返回，旧 Buffer 不覆盖
    pub async fn invoke(
        &self,
        request: command_registry::Invocation,
    ) -> composition_compat::Result<next_agent::Result<command_registry::Execution>> {
        tracing::debug!(event = "source_command_started", "处理来源命令");
        let text = match request.text.trim() {
            "/config-sources" => {
                service::format_configuration(self.sources.config_sources().await?)
            }
            "/instruction-sources" => {
                service::format_instructions(self.sources.instruction_sources().await?)
            }
            "/instructions-reload" => match self.sources.reload_instructions().await? {
                Ok(info) => service::format_instructions(info),
                Err(error) => return Ok(Err(error.into_agent_error())),
            },
            _ => {
                return Ok(Err(next_agent::Error::InvalidArguments(
                    "来源命令不接受参数".into(),
                )));
            }
        };
        let revision = self.buffer.revision().await?;
        self.buffer.update(revision, text).await?;
        self.buffer.open(true).await?;
        tracing::debug!(event = "source_command_completed", "来源视图已发布");
        Ok(Ok(command_registry::Execution::Notice(
            "来源视图已更新".into(),
        )))
    }
}
async fn activate(
    instance: SourceCommands,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<SourceCommands> {
    tracing::debug!(event = "source_commands_installing", "注册来源命令");
    let attached = instance
        .desktop
        .attach("app.sources".into(), "配置与指令来源".into())
        .await?;
    let buffer = BufferClient::new(attached.object, owner.clone())?;
    let handler = Rc::new(SourceHandler {
        sources: instance.sources.clone(),
        buffer,
    })
    .export(&executor, owner)?;
    for (name, description) in [
        ("/config-sources", "查看启动配置来源与覆盖键"),
        ("/instruction-sources", "查看当前指令快照来源"),
        ("/instructions-reload", "原子重载可信指令来源"),
    ] {
        let spec = next_tui::SlashCommand {
            name: name.into(),
            usage: String::new(),
            syntax: Default::default(),
            description: description.into(),
            shortcut: None,
            generation: 0,
        };
        instance
            .registry
            .register(spec, ObjectRef::new(handler.clone())?)
            .await?;
    }
    tracing::debug!(event = "source_commands_ready", "来源命令已注册");
    Ok(instance)
}
/// 将来源命令和展示 Buffer 归入 UI owner；装配失败返回 Protocol
/// UI 所有者退役时回收注册与处理器，不把命令暴露为模型工具
pub async fn install(
    app: &composition_host::Application,
    owner: &GuestContext,
) -> next_agent::Result<()> {
    app.install_in::<SourceCommands>(owner, SourceCommandsInputs {})
        .await
        .map_err(|e| next_agent::Error::Protocol(e.to_string()))?;
    Ok(())
}
