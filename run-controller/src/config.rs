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
pub use magumu_session_api::Role;
/// 角色在实时工具目录上的授权和配置检查。
pub trait RoleExt {
    /// 根据展开后的工具选择和角色权限判断调用授权。
    fn allows(
        &self,
        selection: &crate::capability::Selection,
        name: &str,
        permission: &Permission,
    ) -> bool;
    /// 检查角色配置、权限规则和工具选择。
    fn validate(&self) -> Result<()>;
}
impl RoleExt for Role {
    /// 使用目录展开的选择与权限位；执行时复核任务和冻结代次。
    fn allows(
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
    fn validate(&self) -> Result<()> {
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
pub use magumu_session_api::LuaToolDefinition;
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
