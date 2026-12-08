//! 完整应用配置边界；领域字段与 Schema 由各所有者声明。
#[cfg(test)]
mod boundary_tests;
mod components;
#[cfg(test)]
mod declaration_tests;
mod model_prompts;
#[cfg(test)]
mod owner_tests;
#[cfg(test)]
mod schema_tests;
use composition_config::strict as document;
mod schema;
pub use components::{
    ComponentBackend, ComponentConfig, ComponentTarget,
    resolve_component_versions,
};
use magumu_run_controller::{
    Error, ProviderConfig, Result, declarations::AgentSettings,
};
use magumu_tui::configuration::theme::ThemeConfig;
use schemars::JsonSchema;
use serde::Serialize;
use std::{collections::BTreeSet, path::Path};

/// 严格启动便利聚合；字段由各所有者定义，未知字段仍拒绝
#[derive(Clone, Debug, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// 应用共享执行域和计算预算，由宿主声明。
    #[serde(default)]
    pub execution: composition_host::ExecutionSettings,
    /// 编辑器关联 URI；运行时保留关联，零网络访问。
    #[serde(
        rename = "$schema",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(schema_with = "super::schema_reference::schema")]
    pub schema_reference: Option<String>,
    /// 剪贴板写入策略，由 TUI 声明。
    #[serde(default)]
    pub clipboard: magumu_tui::configuration::ClipboardSettings,
    /// 系统通知投递策略，由 TUI 声明。
    #[serde(default)]
    pub notifications: magumu_tui::configuration::NotificationSettings,
    /// 图片显示协议及预算，由 TUI 声明。
    #[serde(default)]
    pub images: magumu_tui::configuration::ImageSettings,
    /// 内嵌终端启动设置，由 TUI 声明。
    #[serde(default)]
    pub terminal: magumu_tui::embedded_terminal::Settings,
    /// 文档格式开关，由文档读取器声明。
    #[serde(default)]
    pub documents: magumu_document_reader::Settings,
    /// 语言和资源文件，由本地化所有者声明。
    #[serde(default)]
    pub localization: magumu_i18n::Settings,
    /// 外部编辑器启动设置，由 TUI 声明。
    #[serde(default)]
    pub external_editor: magumu_tui::external_editor::Settings,
    /// MCP 连接设置，由协议所有者声明。
    #[serde(default)]
    pub mcp: magumu_mcp_protocol::Settings,
    /// 额外技能来源，由 Skills 所有者声明。
    #[serde(default)]
    pub skills: crate::sources::skills::Settings,
    /// 默认关闭的落盘文件 LSP；启动需要宿主项目信任批准。
    #[serde(default)]
    pub lsp: magumu_run_controller::lsp::Settings,
    /// 独立网络审计；默认仅脱敏元数据，关闭日志仍保持审计。
    #[serde(default)]
    pub network_audit: magumu_run_controller::network_audit::Settings,
    /// Agent 所有者定义的角色、模型与执行设置，共用原根字段布局。
    #[serde(flatten)]
    pub agent: AgentSettings,
    /// 主题选择及覆盖，颜色语义由 TUI 解析
    #[serde(default)]
    pub theme: ThemeConfig,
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
        let schema = schemars::schema_for!(AgentSettings);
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
        let schema_reference = object
            .remove("$schema")
            .as_ref()
            .map(super::schema_reference::parse)
            .transpose()
            .map_err(D::Error::custom)?;
        let clipboard =
            take_owner(object, "clipboard").map_err(D::Error::custom)?;
        let notifications =
            take_owner(object, "notifications").map_err(D::Error::custom)?;
        let execution =
            take_owner(object, "execution").map_err(D::Error::custom)?;
        let images = take_owner(object, "images").map_err(D::Error::custom)?;
        let terminal: magumu_tui::embedded_terminal::Settings =
            take_owner(object, "terminal").map_err(D::Error::custom)?;
        terminal.validate().map_err(D::Error::custom)?;
        let documents =
            take_owner(object, "documents").map_err(D::Error::custom)?;
        let localization =
            take_owner(object, "localization").map_err(D::Error::custom)?;
        let external_editor =
            take_owner(object, "external_editor").map_err(D::Error::custom)?;
        let mcp = take_owner(object, "mcp").map_err(D::Error::custom)?;
        let skills = take_owner(object, "skills").map_err(D::Error::custom)?;
        let theme = match object.remove("theme") {
            Some(value) => {
                serde_json::from_value(value).map_err(D::Error::custom)?
            }
            None => ThemeConfig::default(),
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
            execution,
            schema_reference,
            clipboard,
            notifications,
            images,
            terminal,
            documents,
            localization,
            external_editor,
            mcp,
            skills,
            lsp,
            network_audit,
            agent,
            theme,
            knowledge,
            components,
        })
    }
}
impl Config {
    /// 配置和提示词文件读取上限：2 MiB。
    pub const SOURCE_LIMIT: usize = 2 * 1024 * 1024;
    /// 持久化严格 JSON 入口；所有嵌套对象均检查重复键。
    pub fn parse_document(text: &str) -> Result<serde_json::Value> {
        Ok(document::parse(text)?)
    }
    /// 严格 JSONC 入口；仅解析和校验，文件读取由宿主负责。
    pub fn parse(text: &str) -> Result<Self> {
        let parsed = composition_config::ParsedDocument::parse(text)
            .map_err(|error| Error::Configuration(error.to_string()))?;
        Self::from_document(parsed.into_value())
    }
    /// 消费已通过重复键检查的配置文档。
    pub fn from_document(value: serde_json::Value) -> Result<Self> {
        let config: Self = serde_json::from_value(value)?;
        if config.roles.iter().any(|role| {
            role.system_prompt_file.is_some() && !role.system_prompt.is_empty()
        }) {
            return Err(Error::Configuration(
                "choose system_prompt or system_prompt_file, not both".into(),
            ));
        }
        config.validate()?;
        Ok(config)
    }
    /// 加载有界 UTF-8 常规文件，路径相对声明来源解析。
    pub fn load(path: &Path) -> Result<Self> {
        let mut document =
            composition_config::ParsedDocument::parse(&read_config_text(path)?)
                .map_err(|error| {
                    Error::Configuration(format!("{}:{error}", path.display()))
                })?
                .into_value();
        let source = std::path::absolute(path)?;
        let base = source.parent().expect("configuration file has parent");
        crate::sources::resolve_config_paths(&mut document, base)
            .map_err(|error| Error::Configuration(error.to_string()))?;
        let mut config = Self::from_document(document)?;
        config.agent.model_prompt_overrides =
            model_prompts::load(&mut config.agent.providers, base)?;
        for role in &mut config.roles {
            if let Some(file) = &role.system_prompt_file {
                if !role.system_prompt.is_empty() {
                    return Err(Error::Configuration(
                        "choose system_prompt or system_prompt_file, not both"
                            .into(),
                    ));
                }
                let text = read_config_text(&base.join(file))?;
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
            component.resolve(base);
        }
        Ok(config)
    }
    /// 启动前核对领域配置及跨领域装配约束。
    pub fn validate(&self) -> Result<()> {
        self.execution
            .validate()
            .map_err(|error| Error::Configuration(error.to_string()))?;
        self.images.validate()?;
        self.terminal.validate()?;
        self.external_editor.validate()?;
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
        if self.components.iter().any(|component| {
            matches!(&component.target, ComponentTarget::Model { alias }
                if provider_models.contains(alias))
        }) {
            return Err(Error::Configuration(
                "Provider模型不能由完整模型目标覆盖；请提供Adapter组件".into(),
            ));
        }
        Ok(())
    }
    /// 离线演示设置；Provider 为空。
    pub fn demo() -> Self {
        Self {
            execution: Default::default(),
            schema_reference: None,
            clipboard: Default::default(),
            notifications: Default::default(),
            images: Default::default(),
            terminal: Default::default(),
            documents: Default::default(),
            localization: Default::default(),
            external_editor: Default::default(),
            mcp: Default::default(),
            skills: Default::default(),
            lsp: Default::default(),
            network_audit: Default::default(),
            agent: AgentSettings::demo(),
            theme: ThemeConfig::default(),
            components: vec![],
            knowledge: Default::default(),
        }
    }
    /// 将知识服务输入投影为独立领域设置。
    pub fn knowledge_settings(
        &self,
    ) -> magumu_run_controller::knowledge::KnowledgeSettings {
        magumu_run_controller::knowledge::KnowledgeSettings::new(
            self.knowledge.clone(),
            &self.agent,
        )
    }
}
impl std::ops::Deref for Config {
    type Target = AgentSettings;
    fn deref(&self) -> &Self::Target {
        &self.agent
    }
}
/// 使用所属 Catalog 声明解析显式字段；省略时采用所有者默认值。
fn take_owner<T: serde::de::DeserializeOwned + Default>(
    object: &mut serde_json::Map<String, serde_json::Value>,
    field: &str,
) -> Result<T> {
    let Some(value) = object.remove(field) else {
        return Ok(T::default());
    };
    let catalog = super::Catalog::builtin()?;
    catalog
        .definition(field)
        .expect("builtin owner declaration")
        .compile()
        .and_then(|definition| definition.decode(value))
        .map_err(|error| Error::Configuration(error.to_string()))
}
impl std::ops::DerefMut for Config {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.agent
    }
}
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
    String::from_utf8(bytes)
        .map_err(|_| Error::Configuration("配置来源不是 UTF-8".into()))
}
