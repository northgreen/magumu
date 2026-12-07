//! 普通工具目录接入；权限、lease、锁后复核复用 Tools。
use super::*;
use crate::coordinator::ActorClient as Client;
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
    fn execute(
        &self,
        context: ToolContext,
        arguments: Value,
    ) -> LocalFuture<Result<Value>> {
        let application = self.application.clone();
        let coordinator = self.client.clone();
        let name = self.name;
        Box::pin(async move {
            if context.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let (scope, client) =
                runtime::bound(&application, context.run).await?;
            let allocation = Allocation {
                disk_bytes: arguments["disk_bytes"]
                    .as_u64()
                    .unwrap_or_default(),
                cpu_seconds: arguments["cpu_seconds"].as_u64(),
                cpu_cores: arguments["cpu_cores"].as_u64(),
                concurrency: arguments["concurrency"].as_u64(),
                memory_bytes: arguments["memory_bytes"].as_u64(),
            };
            let result = match name {
                "resource.request" => client.request_limits(allocation).await,
                "resource.extend" => {
                    let object =
                        scope.require(INTERFACE).await.map_err(bridge)?;
                    let admin =
                        ResourceBudgetClient::new(object, scope.context())
                            .map_err(bridge)?;
                    admin.approved_limits(context.run, allocation).await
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
        let mut input = if bytes {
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
        if bytes {
            for (field, description, example) in [
                ("cpu_seconds", "累计CPU秒目标，正整数，省略保留当前值", 60),
                ("cpu_cores", "核心当量目标，正整数，独立于CPU秒", 1),
                ("concurrency", "并发目标，正整数，本期为合作式提示", 2),
                (
                    "memory_bytes",
                    "共享宿主内存提醒目标字节，正整数，非agent独占RSS",
                    1073741824,
                ),
            ] {
                input["properties"][field] = json!({
                    "type": "integer", "minimum": 1,
                    "description": description, "examples": [example],
                });
            }
        }
        registrations.push(tools.register(
            ToolSpec {
                default_policy: None,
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
