//! 导出真实Rust配置类型生成的Schema，供编辑器互操作测试读取。
use composition_config::{Definition, JsonSchema};
use serde::{Deserialize, Serialize};

/// 请求等待策略；仅在下一次请求生效。
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Waiting {
    /// 读取空闲超时，单位毫秒；省略或null表示无限等待。
    #[serde(default)]
    #[schemars(range(min = 1))]
    read_idle_ms: Option<u64>,
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let definition =
        Definition::typed::<Waiting>("example.transport")?.compile()?;
    println!("{}", serde_json::to_string_pretty(definition.schema())?);
    Ok(())
}
