//! 可观察的追加副作用：每次真实工具执行都留下额外字节，重放无法幂等掩盖。
use super::*;
use std::io::Write;

struct AppendEffect;
impl Tool for AppendEffect {
    fn execute(
        &self,
        context: ToolContext,
        args: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        Box::pin(async move {
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(context.workspace.join("effect"))?;
            file.write_all(args["text"].as_str().unwrap().as_bytes())?;
            file.sync_data()?;
            Ok(serde_json::json!({"appended": true}))
        })
    }
}

pub(super) fn register(tools: &Tools) -> Registration {
    tools.register(ToolSpec {
        name: "fault.effect".into(),
        description: "追加真实文件副作用计数".into(),
        input: serde_json::json!({
            "type": "object", "properties": {"text": {"type": "string"}},
            "required": ["text"], "additionalProperties": false,
        }),
        output: serde_json::json!({"type": "object"}),
        generation: 0,
        permission: Permission::Write,
        parallel: false,
        default_policy: None,
    }, AppendEffect).unwrap()
}

pub(super) fn config() -> AgentSettings {
    let mut config = AgentSettings::demo();
    config.context_limit = 1_000_000;
    for role in &mut config.roles {
        role.tools.push("fault.effect".into());
    }
    config
}
