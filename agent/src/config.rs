//! 严格无版本配置边界与实时角色规则；发现及项目信任由宿主管理
//!
//! JSON 先检查所有对象的重复键，再反序列化并验证预算、能力和装配契约
use crate::{Error, Permission, Result};
mod components;
mod compression_timeout;
#[cfg(test)]
mod declaration_tests;
/// 各 Agent 子系统的独立配置声明，不依赖应用聚合 Config。
pub mod declarations;
pub use declarations::ToolExecution as ToolExecutionMode;
mod document;
pub mod external;
mod model_prompts;
mod providers;
pub(crate) mod retry;
/// 角色声明、继承解析及来源检视。
pub mod roles;
pub use retry::RetryRule;
pub mod retrieval;
mod schema;
#[cfg(test)]
mod schema_tests;
pub mod theme;
pub use components::{
    ComponentBackend, ComponentConfig, ComponentTarget,
    resolve_component_versions,
};
pub use providers::{ModelConfig, ProviderConfig, RetryPolicy};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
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
        "id": "protect-secrets",
        "tool": "fs.read",
        "effect": "conditional_deny",
        "condition": {
            "kind": "all",
            "fields": [{
                "path": ["arguments", "path"],
                "test": {"op": "regex", "value": "[/]secrets[/]"}
            }]
        }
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
    /// 使用目录统一展开的选择与权限位；执行时仍须复核任务和冻结代次。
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
    /// 校验非空名称/提示词及唯一工具名，失败为 Configuration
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
/// 严格启动便利聚合；字段由各所有者定义，未知字段仍拒绝
#[derive(Clone, Debug, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// 默认关闭的落盘文件 LSP；启动需要宿主项目信任批准。
    #[serde(default)]
    pub lsp: crate::lsp::Settings,
    /// 独立网络审计；默认仅脱敏元数据，关闭日志仍保持审计。
    #[serde(default)]
    pub network_audit: crate::network_audit::Settings,
    /// Agent 所有者定义的角色、模型与执行设置，共用原根字段布局。
    #[serde(flatten)]
    pub agent: declarations::AgentSettings,
    /// 主题选择及覆盖，颜色语义由 TUI 解析
    #[serde(default)]
    pub theme: theme::ThemeConfig,
    /// 默认关闭的知识维护配置
    #[serde(default)]
    pub knowledge: magumu_knowledge::MaintenanceConfig,
    /// 显式装配组件列表
    #[serde(default)]
    #[schemars(length(max = components::MAX_COMPONENTS))]
    pub components: Vec<ComponentConfig>,
}
impl<'de> serde::Deserialize<'de> for Config {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        use serde::de::Error as _;
        let mut value = document::deserialize(deserializer)?;
        resolve_component_versions(&mut value).map_err(D::Error::custom)?;
        let object = value
            .as_object_mut()
            .ok_or_else(|| D::Error::custom("配置须为对象"))?;
        let schema = schemars::schema_for!(declarations::AgentSettings);
        let keys = schema
            .get("properties")
            .and_then(|v| v.as_object())
            .expect("AgentSettings object schema");
        let mut agent = serde_json::Map::new();
        for key in keys.keys() {
            if let Some(value) = object.remove(key) {
                agent.insert(key.clone(), value);
            }
        }
        let agent = serde_json::from_value(serde_json::Value::Object(agent))
            .map_err(D::Error::custom)?;
        if object.contains_key("version") {
            return Err(D::Error::custom("请删除应用配置根字段 version"));
        }
        let theme = match object.remove("theme") {
            Some(value) => {
                serde_json::from_value(value).map_err(D::Error::custom)?
            }
            None => theme::ThemeConfig::default(),
        };
        let network_audit = object
            .remove("network_audit")
            .map(serde_json::from_value)
            .transpose()
            .map_err(D::Error::custom)?
            .unwrap_or_default();
        let lsp = object
            .remove("lsp")
            .map(serde_json::from_value)
            .transpose()
            .map_err(D::Error::custom)?
            .unwrap_or_default();
        let knowledge = match object.remove("knowledge") {
            Some(value) => {
                serde_json::from_value(value).map_err(D::Error::custom)?
            }
            None => magumu_knowledge::MaintenanceConfig::default(),
        };
        let components = serde_json::from_value(
            object.remove("components").unwrap_or(serde_json::json!([])),
        )
        .map_err(D::Error::custom)?;
        if let Some(key) = object.keys().next() {
            return Err(D::Error::custom(format!("unknown field `{key}`")));
        }
        Ok(Self {
            lsp,
            network_audit,
            agent,
            theme,
            knowledge,
            components,
        })
    }
}
pub(super) const MAX_RETENTION: usize = 1024;
const MAX_LUA_SOURCE_BYTES: usize = 131072;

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
    /// 生成只读、可并行的未注册声明；真实 generation 在注册时分配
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
impl Config {
    /// 显式配置及提示词文件最多读取 2MiB
    pub const SOURCE_LIMIT: usize = 2 * 1024 * 1024;
    /// 持久化 JSON 的统一入口：包括开放 options 在内的对象均拒绝重复键。
    /// 此处不记录正文；分层合并前必须先经过此检查。
    pub fn parse_document(text: &str) -> Result<serde_json::Value> {
        Ok(document::parse(text)?)
    }
    /// 解析 JSONC 并严格验证完整配置；不读取提示词或组件文件
    ///
    /// 重复键、未知字段、旧版本和无效预算返回 Configuration
    pub fn parse(text: &str) -> Result<Self> {
        let parsed = composition_config::ParsedDocument::parse(text)
            .map_err(|error| Error::Configuration(error.to_string()))?;
        Self::from_document(parsed.into_value())
    }
    /// 从已通过重复键检查的配置边界构造启动类型。
    pub fn from_document(value: serde_json::Value) -> Result<Self> {
        let c: Self = serde_json::from_value(value)?;
        if c.roles.iter().any(|r| {
            r.system_prompt_file.is_some() && !r.system_prompt.is_empty()
        }) {
            return Err(Error::Configuration(
                "choose system_prompt or system_prompt_file, not both".into(),
            ));
        }
        c.validate()?;
        Ok(c)
    }
    /// 加载有限大小常规 UTF-8 文件，并相对 path 解析提示词与组件路径
    ///
    /// 不负责自动发现/项目信任；文件错误为 Io，格式/大小/空提示词为 Configuration
    pub fn load(path: &Path) -> Result<Self> {
        let mut document =
            composition_config::ParsedDocument::parse(&read_config_text(path)?)
                .map_err(|error| {
                    Error::Configuration(format!("{}:{error}", path.display()))
                })?
                .into_value();
        if let Some(catalogs) = document
            .get_mut("catalogs")
            .and_then(serde_json::Value::as_array_mut)
        {
            for catalog in catalogs {
                if let Some(file) = catalog.get("path").and_then(|p| p.as_str())
                    && Path::new(file).is_relative()
                {
                    catalog["path"] = path
                        .parent()
                        .unwrap_or(Path::new("."))
                        .join(file)
                        .to_string_lossy()
                        .into_owned()
                        .into();
                }
            }
        }
        let mut config = Self::from_document(document)?;
        config.agent.model_prompt_overrides = model_prompts::load(
            &mut config.agent.providers,
            path.parent().unwrap_or(Path::new(".")),
        )?;
        for role in &mut config.roles {
            if let Some(file) = &role.system_prompt_file {
                if !role.system_prompt.is_empty() {
                    return Err(Error::Configuration(
                        "choose system_prompt or system_prompt_file, not both"
                            .into(),
                    ));
                }
                let text = read_config_text(
                    &path.parent().unwrap_or(Path::new(".")).join(file),
                )?;
                role.system_prompt =
                    text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned();
                if role.system_prompt.trim().is_empty() {
                    return Err(Error::Configuration(
                        "empty prompt file".into(),
                    ));
                }
            }
        }
        for component in &mut config.components {
            component.resolve(path.parent().unwrap_or(Path::new(".")));
        }
        Ok(config)
    }
    /// 验证版本、角色、Provider、组件及项目共享检索/维护预算
    ///
    /// 无网络和模型请求；任一约束失败返回 Configuration，不隐式纠正配置
    pub fn validate(&self) -> Result<()> {
        self.lsp.validate()?;
        self.network_audit.validate()?;
        self.agent.validate()?;
        self.theme.validate()?;
        self.retrieval.validate_project_budget(&self.knowledge)?;
        magumu_knowledge::MaintenanceConfig::parse_json(
            &serde_json::to_string(&self.knowledge)?,
        )
        .map_err(|error| Error::Configuration(error.to_string()))?;
        components::validate_list(&self.components)?;
        let provider_models = self
            .providers
            .iter()
            .flat_map(|provider| {
                provider
                    .models
                    .iter()
                    .map(move |model| provider.model_id(model))
            })
            .collect::<BTreeSet<_>>();
        let overrides_provider = self.components.iter().any(|component| {
            matches!(
                &component.target,
                ComponentTarget::Model { alias } if provider_models.contains(alias)
            )
        });
        if overrides_provider {
            return Err(Error::Configuration(
                "Provider模型不能由完整模型目标覆盖；请提供Adapter组件".into(),
            ));
        }
        Ok(())
    }
    /// 返回离线演示默认角色及限制；Provider 为空，不调用真实服务
    pub fn demo() -> Self {
        Self {
            lsp: Default::default(),
            network_audit: Default::default(),
            agent: declarations::AgentSettings::demo(),
            theme: theme::ThemeConfig::default(),
            components: vec![],
            knowledge: Default::default(),
        }
    }
    /// 启动时投影知识所需输入，不让后台持有全局配置。
    pub fn knowledge_settings(&self) -> crate::knowledge::KnowledgeSettings {
        crate::knowledge::KnowledgeSettings::new(
            self.knowledge.clone(),
            &self.agent,
        )
    }
}

impl std::ops::Deref for Config {
    type Target = declarations::AgentSettings;

    fn deref(&self) -> &Self::Target {
        &self.agent
    }
}
impl std::ops::DerefMut for Config {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.agent
    }
}

/// 显式加载 API 不负责授予项目信任；宿主自动发现应使用自己的可信根校验。
/// 常规文件和实际读取双重限额避免目录/FIFO 或增长文件拖住配置入口。
fn read_config_text(path: &Path) -> Result<String> {
    use std::io::Read;
    const LIMIT: u64 = Config::SOURCE_LIMIT as u64;
    let metadata = std::fs::metadata(path)?;
    if !metadata.is_file() || metadata.len() > LIMIT {
        return Err(Error::Configuration(
            "配置来源必须是至多 2 MiB 的常规文件".into(),
        ));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(Error::Configuration("配置来源超过 2 MiB".into()));
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| Error::Configuration("配置来源不是 UTF-8".into()))?;
    Ok(text)
}
/// 工作区输入值；实际访问边界由 workspace_root/resolve 规范化校验
#[derive(Clone, Debug)]
pub struct Workspace {
    /// 用户指定的根路径
    pub root: PathBuf,
}
