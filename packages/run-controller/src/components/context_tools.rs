//! 可信用户ctx能力；只转交现有Actor权威，不授予普通扩展管理权限。
use crate::coordinator::ActorClient as Client;
use crate::{ContextTool, Error, Id, Result};
use composition_compat::{Data, component_interface};

/// 宿主私有ctx接口，普通组件清单禁止请求此权限。
pub const INTERFACE: &str = "agent.context_tools/v1";

/// 共享既有Client及任务来源，不启动第二个协调器或知识库。
#[derive(composition_host::Component)]
pub struct ContextTools {
    #[input]
    client: Client,
}

#[component_interface(namespace = "agent", name = "context_tools", version = 1)]
impl ContextTools {
    /// 与模型共用Schema、角色白名单、实时授权与Journal确认。
    pub async fn execute(
        &self,
        agent: Id,
        tool: String,
        arguments: Data,
    ) -> composition_compat::Result<Result<Data>> {
        let tool = match tool.as_str() {
            "memory" => ContextTool::Memory,
            "note" => ContextTool::Note,
            "search" => ContextTool::Search,
            "expand" => ContextTool::Expand,
            "reduce" => ContextTool::Reduce,
            _ => {
                return Ok(Err(Error::InvalidArguments(
                    "未知ctx子命令".into(),
                )));
            }
        };
        let arguments = arguments.into_json()?;
        let result = self.client.context_tool(agent, tool, arguments).await;
        match result {
            Ok(value) => Ok(Ok(Data::from_json(value)?)),
            Err(error) => Ok(Err(error)),
        }
    }
}

pub(crate) async fn install(
    application: &crate::Application,
    client: Client,
) -> Result<()> {
    application
        .install::<ContextTools>(ContextToolsInputs { client })
        .await
        .map_err(|error| Error::Protocol(format!("ctx组件：{error}")))?;
    Ok(())
}
