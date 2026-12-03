//! 编排措施和角色配置；完整应用配置由应用组合根持有。
use crate::{Error, Permission, Result};
mod compression_timeout;
pub mod declarations;
use composition_config::strict as document;
pub use declarations::{AgentSettings, ToolExecution as ToolExecutionMode};
pub mod external;
mod providers;
pub(crate) mod retry;
pub mod roles;
pub use retry::RetryRule;
pub mod retrieval;
mod schema;
pub use providers::{ModelConfig, ProviderConfig, RetryPolicy};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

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
    #[schemars(transform = schema::role_tools)]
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
impl Role {
    /// 使用目录展开的选择与权限位；执行时复核任务和冻结代次。
    pub fn allows(
        &self,
        selection: &crate::capability::Selection,
        name: &str,
        permission: &Permission,
    ) -> bool {
        selection.contains(name)
            && match permission {
                Permission::Read => true,
                Permission::Write => self.write,
                Permission::Execute => self.execute,
                Permission::Manage => self.manage,
            }
    }
    /// 核对角色身份、提示词、权限规则和工具选择。
    pub fn validate(&self) -> Result<()> {
        if self
            .system_prompt_file
            .as_ref()
            .is_some_and(|path| path.to_str().is_none())
        {
            return Err(Error::Configuration(
                "role system_prompt_file must be UTF-8".into(),
            ));
        }
        if self.name.trim().is_empty()
            || self.name.chars().any(char::is_control)
            || (self.system_prompt.trim().is_empty()
                && self.system_prompt_file.is_none())
        {
            return Err(Error::Configuration(
                "role name/prompt must not be empty".into(),
            ));
        }
        crate::permission::CompiledRules::compile(&self.permissions)?;
        for names in [
            &self.capabilities,
            &self.disabled_capabilities,
            &self.tools,
            &self.disabled_tools,
        ] {
            let mut unique = BTreeSet::new();
            if names.iter().any(|name| {
                name.is_empty()
                    || name.trim() != name
                    || name.chars().any(char::is_control)
                    || !unique.insert(name)
            }) {
                return Err(Error::Configuration(
                    "invalid or duplicate role selection".into(),
                ));
            }
        }
        Ok(())
    }
}
pub(super) const MAX_RETENTION: usize = 1024;
const MAX_LUA_SOURCE_BYTES: usize = 131072;
/// 应用清单复用工具所有者的完整声明校验。
pub fn validate_tool_declaration(spec: &crate::ToolSpec) -> Result<()> {
    crate::tools::validate_spec(spec)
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
/// 内置 HTTP 适配器连接输入；运行期凭据缓存由传输独立持有。
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HttpModelSettings {
    /// 连接/响应头/读空闲的独立超时
    #[serde(default)]
    pub timeouts: crate::ModelTimeouts,
    /// 本地模型别名
    pub name: String,
    /// 完整 HTTP 请求地址
    pub endpoint: String,
    /// 供应商模型身份
    pub model: String,
    /// 凭据环境变量名，None 不发送 Bearer 凭据
    pub api_key_env: Option<String>,
    /// 直接凭据或受管 argv 命令；与环境变量引用互斥。
    #[serde(default)]
    pub api_key: Option<crate::credentials::CredentialSource>,
}
/// 工作区输入值；实际访问边界由 workspace_root/resolve 校验。
#[derive(Clone, Debug)]
pub struct Workspace {
    /// 用户指定的根路径。
    pub root: PathBuf,
}
