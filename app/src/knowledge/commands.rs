//! 费用和后台状态只在显式命令中读库，绘制和收键路径不访问SQLite。
//!
//! 依赖 KnowledgeRuntime、命令目录和 Desktop；只读投影维护状态到组件自有 Buffer
//! 花费与任务状态以知识库为准，此门面不启用后台工作或修改费用记录
use composition_compat::{
    ExportObject, GuestContext, LocalExecutor, ObjectRef, component_interface,
};
use magumu_run_controller::{knowledge::KnowledgeRuntime, *};
use magumu_tui::components::{BufferClient, DesktopClient, command_registry};
use std::rc::Rc;

#[derive(composition_host::Component)]
#[component(initialize=activate)]
struct KnowledgeCommands {
    #[input]
    runtime: KnowledgeRuntime,
    #[inject]
    registry: command_registry::CommandDirectoryClient,
    #[inject]
    desktop: DesktopClient,
}
#[component_interface(
    namespace = "app",
    name = "knowledge_commands",
    version = 1
)]
impl KnowledgeCommands {
    /// 表示只读状态命令已经注册；本方法不读取 SQLite
    pub fn ready(&self) -> composition_compat::Result<()> {
        Ok(())
    }
}
struct Handler {
    runtime: KnowledgeRuntime,
    buffer: BufferClient,
}
#[component_interface(namespace = "ui", name = "command_handler", version = 2)]
impl Handler {
    /// 显式读取维护状态并更新专用 Buffer；查询错误保留为业务 Result
    pub async fn invoke(
        &self,
        request: command_registry::Invocation,
    ) -> composition_compat::Result<Result<command_registry::Execution>> {
        if request.text.trim() != "/knowledge-status" {
            return Ok(Err(Error::InvalidArguments(
                "知识状态命令不接受参数".into(),
            )));
        }
        let status = match self.runtime.status() {
            Ok(status) => status,
            Err(error) => return Ok(Err(error)),
        };
        let last_error = status
            .last_error
            .as_ref()
            .map(|error| match error {
                Error::Knowledge(error) => error.kind(),
                other => other.kind(),
            })
            .unwrap_or("无");
        let text = format!(
            concat!(
                "项目知识维护\n状态：{}\n模型：{}\n",
                "当前时间窗保守预留token：{}\n当前时间窗保守预留费用（微单位）：{}\n",
                "已记录实际输入token：{}\n已记录实际输出token：{}\n",
                "最近维护错误：{}\n"
            ),
            if status.enabled {
                "enabled"
            } else {
                "disabled"
            },
            status.model,
            status.spending.reserved_tokens,
            status.spending.reserved_money_micros,
            status.spending.recorded_input_tokens,
            status.spending.recorded_output_tokens,
            last_error
        );
        let revision = self.buffer.revision().await?;
        self.buffer.update(revision, text).await?;
        self.buffer.open(true).await?;
        Ok(Ok(command_registry::Execution::Notice(
            "知识维护状态已更新".into(),
        )))
    }
}
async fn activate(
    instance: KnowledgeCommands,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<KnowledgeCommands> {
    let attached = instance
        .desktop
        .attach("app.knowledge-status".into(), "项目知识维护".into())
        .await?;
    let buffer = BufferClient::new(attached.object, owner.clone())?;
    let handler = Rc::new(Handler {
        runtime: instance.runtime.clone(),
        buffer,
    })
    .export(&executor, owner)?;
    instance
        .registry
        .register(
            magumu_tui::SlashCommand {
                name: "/knowledge-status".into(),
                usage: String::new(),
                syntax: Default::default(),
                description: "查看维护开关、费用预留、实际usage和错误类型"
                    .into(),
                shortcut: None,
                generation: 0,
            },
            ObjectRef::new(handler)?,
        )
        .await?;
    Ok(instance)
}
/// 在 owner 生命周期内注册只读知识状态视图；装配错误映射为 Protocol
/// 不启用维护任务，不在收键或绘制路径读取 SQLite
pub async fn install(
    application: &Application,
    owner: &GuestContext,
    runtime: KnowledgeRuntime,
) -> Result<()> {
    application
        .install_in::<KnowledgeCommands>(
            owner,
            KnowledgeCommandsInputs { runtime },
        )
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?;
    Ok(())
}
