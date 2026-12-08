//! 显式Lua工具的无副作用声明，解释器由宿主语言后端独立装配。
use crate::{Permission, ToolSpec};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 单份 Lua 工具源码的 UTF-8 字节上限（128 KiB），准备前按此检查。
pub const MAX_LUA_SOURCE_BYTES: usize = 131072;

/// 配置源中的纯转换脚本。
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LuaToolDefinition {
    /// 精确名称。
    pub name: String,
    /// 模型可见说明。
    pub description: String,
    /// 输入Schema。
    pub input: serde_json::Value,
    /// 输出Schema。
    pub output: serde_json::Value,
    /// 返回工具函数的源码。
    #[schemars(length(max = MAX_LUA_SOURCE_BYTES))]
    pub source: String,
}
impl LuaToolDefinition {
    /// 生成只读、可并行的未注册声明。
    pub fn spec(&self) -> ToolSpec {
        ToolSpec {
            default_policy: None,
            name: self.name.clone(),
            description: self.description.clone(),
            input: self.input.clone(),
            output: self.output.clone(),
            generation: 0,
            permission: Permission::Read,
            parallel: true,
        }
    }
}
