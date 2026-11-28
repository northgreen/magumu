//! 普通工具目录接入；权限、lease、锁后复核复用 Tools。
use super::*;
use crate::{
    tools::{Registration, Tool, ToolContext},
    *,
};
use serde_json::{Value, json};

struct ResourceTool {
    application: Application,
    client: Client,
    name: &'static str,
}
impl Tool for ResourceTool {
    fn execute(&self, context: ToolContext, arguments: Value) -> LocalFuture<Result<Value>> {
        let application = self.application.clone();
        let coordinator = self.client.clone();
        let name = self.name;
        Box::pin(async move {
            if context.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let (scope, client) = runtime::bound(&application, context.run).await?;
            let bytes = arguments["disk_bytes"].as_u64().unwrap_or_default();
            let result = match name {
                "resource.request" => client.request(bytes).await,
                "resource.extend" => {
                    let object = scope.require(INTERFACE).await.map_err(bridge)?;
                    let admin =
                        ResourceBudgetClient::new(object, scope.context()).map_err(bridge)?;
                    admin.approved_extend(context.run, bytes).await
                }
                "resource.release" => client.release().await,
                _ => client.status().await,
            }
            .map_err(bridge)?;
            let output = match result {
                Ok(status) => {
                    runtime::checkpoint(&coordinator, status.clone()).await?;
                    json!({"status": status})
                }
                Err(error) => json!({"error": error}),
            };
            scope.close().await.map_err(bridge)?;
            Ok(output)
        })
    }
}
/// 注册四个模型工具；调用方保留回执，角色显式白名单决定可见性。
pub fn register(tools: &Tools, client: &Client) -> Result<Vec<Registration>> {
    let mut registrations = vec![];
    for (name, description, bytes, permission) in [
        (
            "resource.request",
            "申请当前任务新增磁盘额度，采用绝对字节量；实际用量来自共享监测",
            true,
            Permission::Read,
        ),
        (
            "resource.status",
            "查询当前执行的额度、共享磁盘和应用级进程事实",
            false,
            Permission::Read,
        ),
        (
            "resource.extend",
            "请求人工确认追加额度，绝对字节量仍受全局硬上限约束",
            true,
            Permission::Manage,
        ),
        (
            "resource.release",
            "释放当前执行预留，实际文件占用仍保留",
            false,
            Permission::Read,
        ),
    ] {
        let input = if bytes {
            json!({
                "type": "object",
                "description": "当前真实执行的磁盘申请，身份由宿主绑定",
                "properties": {"disk_bytes": {
                    "type": "integer", "minimum": 1,
                    "description": "获准新增磁盘的绝对字节数，正整数",
                    "examples": [1048576]
                }},
                "required": ["disk_bytes"], "additionalProperties": false
            })
        } else {
            json!({
                "type": "object", "properties": {}, "additionalProperties": false
            })
        };
        registrations.push(tools.register(
            ToolSpec {
                name: name.into(),
                description: description.into(),
                input,
                output: json!({"type": "object"}),
                generation: 0,
                permission,
                parallel: false,
            },
            ResourceTool {
                application: client.application(),
                client: client.clone(),
                name,
            },
        )?);
    }
    Ok(registrations)
}
