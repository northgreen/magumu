//! 会话角色和纯转换工具的配置数据。
use crate::Permission;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
const MAX_LUA_SOURCE_BYTES: usize = 131072;
/// 角色的系统提示词和精确工具白名单；提示词本身不能授予能力
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Role {
    /// 唯一角色键，非空白且不含控制字符，由 Role::validate 核对
    #[schemars(length(min = 1), regex(pattern = r"^[^\x00-\x1F\x7F]*$"))]
    pub name: String,
    /// 内联可信规则，与 system_prompt_file 二选一；不得同时为空，
    /// 由 Config::parse 和 Role::validate 核对
    #[serde(default)]
    pub system_prompt: String,
    /// 相对配置文件解析的提示词文件，由宿主加载
    #[serde(default)]
    pub system_prompt_file: Option<PathBuf>,
    /// 精确工具名列表，不支持通配匹配
    #[serde(default)]
    pub tools: Vec<String>,
    /// 最终展开后移除的精确工具名；历史缺省为空。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_tools: Vec<String>,
    /// 禁用组展开出的全部工具，含其他来源选中的同名工具。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_capabilities: Vec<String>,
    /// 精确能力名；与 tools 有序合并，工具选择仍受权限位和任务上限裁剪。
    #[serde(default)]
    #[schemars(extend("examples" = [["builtin.read", "user.review"]]))]
    pub capabilities: Vec<String>,
    /// 角色字段规则，默认空表；作用域位于 workspace 与 user 之间。
    /// 规则约束已选择能力，并受权限位、父角色及任务上限约束。
    #[serde(default)]
    #[schemars(extend("examples" = [[{
        "id": "protect-secrets", "tool": "fs.read",
        "effect": "conditional_deny",
        "condition": {"kind": "all", "fields": [{
            "path": ["arguments", "path"],
            "test": {"op": "regex", "value": "[/]secrets[/]"}
        }]}
    }]]))]
    pub permissions: Vec<crate::permission::Rule>,
    /// 是否允许写工具
    #[serde(default)]
    pub write: bool,
    /// 是否允许执行进程
    #[serde(default)]
    pub execute: bool,
    /// 是否允许管理能力
    #[serde(default)]
    pub manage: bool,
    /// 写入是否需要可信用户确认，默认 true
    #[serde(default = "yes")]
    pub confirm_write: bool,
}
fn yes() -> bool {
    true
}
/// 显式纯转换脚本；不隐式提供文件、网络或 stdout 能力
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LuaToolDefinition {
    /// 精确注册名称
    pub name: String,
    /// 模型可见说明
    pub description: String,
    /// 参数 JSON Schema 用户数据；由 crate::schema::check_schema 校验支持子集
    pub input: serde_json::Value,
    /// 结果 JSON Schema 用户数据；由 crate::schema::check_schema 校验支持子集
    pub output: serde_json::Value,
    /// 返回工具函数的 Lua 源码，最多 128KiB UTF-8 字节；
    /// 字节数由 AgentSettings::validate 核对，Schema 字符上限仅是必要条件
    #[schemars(length(max = MAX_LUA_SOURCE_BYTES))]
    pub source: String,
}
impl LuaToolDefinition {
    /// 生成只读、可并行的未注册声明。
    pub fn spec(&self) -> crate::ToolSpec {
        crate::ToolSpec {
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

impl Role {
    /// 核对名称、提示词、选择唯一性和字段规则的组件合同表示。
    /// 权限规则的实际编译和求值由宿主权限服务执行。
    pub fn validate(&self) -> crate::Result<()> {
        if self.name.trim().is_empty()
            || self.name.chars().any(char::is_control)
            || (self.system_prompt.trim().is_empty()
                && self.system_prompt_file.is_none())
            || self
                .system_prompt_file
                .as_ref()
                .is_some_and(|path| path.to_str().is_none())
        {
            return Err(crate::Error::Configuration(
                "角色名称、提示词或路径无效".into(),
            ));
        }
        for names in [
            &self.tools,
            &self.capabilities,
            &self.disabled_tools,
            &self.disabled_capabilities,
        ] {
            let mut unique = std::collections::BTreeSet::new();
            if names.iter().any(|name| {
                name.trim().is_empty()
                    || name.trim() != name
                    || name.chars().any(char::is_control)
                    || !unique.insert(name)
            }) {
                return Err(crate::Error::Configuration(
                    "角色选择包含无效或重复身份".into(),
                ));
            }
        }
        for rule in &self.permissions {
            composition_compat::ComponentValue::into_value(rule.clone())
                .map_err(|error| {
                    crate::Error::Configuration(error.to_string())
                })?;
        }
        Ok(())
    }
}
impl Role {
    /// 查询已展开选择与角色权限位的交集，执行时仍由宿主复核当前授权。
    pub fn allows(
        &self,
        selection: &crate::capability::Selection,
        name: &str,
        permission: &crate::Permission,
    ) -> bool {
        selection.contains(name)
            && match permission {
                crate::Permission::Read => true,
                crate::Permission::Write => self.write,
                crate::Permission::Execute => self.execute,
                crate::Permission::Manage => self.manage,
            }
    }
}
