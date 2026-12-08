//! 可信装配入口持有控制面；组件只取得自己的一段 Binder。
use super::{Catalog, configuration_error, discovery::Candidate};
use composition_compat::{Data, Object, Value};
use composition_config::{ConfigBinding, ConfigRef, JsonSchema};
use composition_host::{
    Application, Scope,
    configuration::{self, CONTROL, ConfigurationControlClient},
};
use magumu_run_controller::{Error, Result};
use serde::de::DeserializeOwned;
use serde_json::Value as Json;
use std::sync::atomic::{AtomicU64, Ordering};

/// 启动装配持有的三个独立 Reader；普通组件不接收这个组合根对象。
pub struct InstalledConfiguration {
    execution: ConfigRef<composition_host::ExecutionSettings>,
    lsp: ConfigRef<magumu_run_controller::lsp::Settings>,
    terminal: ConfigRef<magumu_tui::embedded_terminal::Settings>,
    external_editor: ConfigRef<magumu_tui::external_editor::Settings>,
    _scope: Scope,
    agent: ConfigRef<magumu_run_controller::declarations::AgentSettings>,
    theme: ConfigRef<magumu_tui::configuration::theme::ThemeConfig>,
    knowledge: ConfigRef<magumu_knowledge::MaintenanceConfig>,
    network_audit: ConfigRef<magumu_run_controller::network_audit::Settings>,
    skills: ConfigRef<crate::sources::skills::Settings>,
    clipboard: ConfigRef<magumu_tui::configuration::ClipboardSettings>,
    notifications: ConfigRef<magumu_tui::configuration::NotificationSettings>,
    images: ConfigRef<magumu_tui::configuration::ImageSettings>,
    localization: ConfigRef<magumu_i18n::Settings>,
    mcp: ConfigRef<magumu_mcp_protocol::Settings>,
    documents: ConfigRef<magumu_document_reader::Settings>,
}
impl InstalledConfiguration {
    /// 从 TUI 所有者读取系统通知策略。
    pub async fn notifications(
        &self,
    ) -> Result<magumu_tui::configuration::NotificationSettings> {
        Ok(self.notifications.read().await.map_err(bridge)?.value)
    }
    pub async fn terminal(
        &self,
    ) -> Result<magumu_tui::embedded_terminal::Settings> {
        let settings = self.terminal.read().await.map_err(bridge)?.value;
        settings.validate()?;
        Ok(settings)
    }
    /// 按文档来源所有者的声明读取开关，零文件正文加载。
    pub async fn documents(&self) -> Result<magumu_document_reader::Settings> {
        Ok(self.documents.read().await.map_err(bridge)?.value)
    }
    /// 读取本地化所有者的语言与显式资源文件，不读取角色或模型配置。
    pub async fn localization(&self) -> Result<magumu_i18n::Settings> {
        Ok(self.localization.read().await.map_err(bridge)?.value)
    }
    pub async fn external_editor(
        &self,
    ) -> Result<magumu_tui::external_editor::Settings> {
        let settings = self.external_editor.read().await.map_err(bridge)?.value;
        settings.validate()?;
        Ok(settings)
    }
    /// 读取TUI剪贴板所有者的显式写入策略。
    pub async fn clipboard(
        &self,
    ) -> Result<magumu_tui::configuration::ClipboardSettings> {
        Ok(self.clipboard.read().await.map_err(bridge)?.value)
    }
    /// 从图片所有者Reader读取严格显示配置。
    pub async fn images(
        &self,
    ) -> Result<magumu_tui::configuration::ImageSettings> {
        Ok(self.images.read().await.map_err(bridge)?.value)
    }
    /// 读取MCP组件自带Schema约束的独立配置段。
    pub async fn mcp(&self) -> Result<magumu_mcp_protocol::Settings> {
        Ok(self.mcp.read().await.map_err(bridge)?.value)
    }
    /// 只读取 Skills 所有者的限域设置，不扩展中央 Config。
    pub async fn skills(&self) -> Result<crate::sources::skills::Settings> {
        Ok(self.skills.read().await.map_err(bridge)?.value)
    }
    /// 从真实配置服务读取所属段，投影到既有启动便利 DTO；只在启动调用一次。
    pub async fn bootstrap(
        &self,
        mut config: super::Config,
    ) -> Result<super::Config> {
        let loaded_roles = config.roles.clone();
        let loaded_catalogs = config.catalogs.clone();
        let loaded_metadata = config.model_metadata.clone();
        self.agent
            .read()
            .await
            .map_err(bridge)?
            .value
            .apply(&mut config.agent);
        config.agent.catalogs = loaded_catalogs;
        config.agent.model_metadata = loaded_metadata;
        config.theme = self.theme.read().await.map_err(bridge)?.value;
        config.execution = self.execution.read().await.map_err(bridge)?.value;
        config.knowledge = self.knowledge.read().await.map_err(bridge)?.value;
        config.network_audit =
            self.network_audit.read().await.map_err(bridge)?.value;
        config.lsp = self.lsp.read().await.map_err(bridge)?.value;
        config.clipboard = self.clipboard().await?;
        config.notifications = self.notifications().await?;
        config.images = self.images().await?;
        config.terminal = self.terminal().await?;
        config.documents = self.documents().await?;
        config.localization = self.localization().await?;
        config.external_editor = self.external_editor().await?;
        config.mcp = self.mcp().await?;
        config.skills = self.skills().await?;
        // 提示词正文由来源加载器按可信根加载，不能被未展开的文件引用覆盖。
        for role in &mut config.roles {
            if role.system_prompt_file.is_some() {
                let loaded = loaded_roles
                    .iter()
                    .find(|loaded| {
                        loaded.name == role.name
                            && loaded.system_prompt_file
                                == role.system_prompt_file
                    })
                    .ok_or_else(|| {
                        Error::Configuration(
                            "提示词来源与配置 Reader 不一致".into(),
                        )
                    })?;
                role.system_prompt.clone_from(&loaded.system_prompt);
            }
        }
        Ok(config)
    }
}

/// 为内置声明安装服务；仅在启动使用，配置值不写入公开目录。
pub async fn install(
    app: &Application,
    document: &Json,
) -> Result<InstalledConfiguration> {
    configuration::install(app).await.map_err(bridge)?;
    let scope = app
        .scope_root("configuration.application", vec![CONTROL.into()])
        .await
        .map_err(bridge)?;
    let control = controller(&scope).await?;
    let catalog = Catalog::builtin()?;
    for id in [
        "execution",
        "lsp",
        "terminal",
        "external_editor",
        "agent",
        "theme",
        "knowledge",
        "skills",
        "documents",
        "clipboard",
        "notifications",
        "images",
        "localization",
        "mcp",
        "network_audit",
    ] {
        let definition =
            catalog.definition(id).expect("builtin declaration").clone();
        let value = if id == "agent" {
            agent_value(document, &definition)?
        } else {
            match document.get(id) {
                Some(value) => value.clone(),
                None if id == "execution" => serde_json::to_value(
                    composition_host::ExecutionSettings::default(),
                )?,
                None if id == "theme" => serde_json::to_value(
                    magumu_tui::configuration::theme::ThemeConfig::default(),
                )?,
                None if id == "external_editor" => serde_json::to_value(
                    magumu_tui::external_editor::Settings::default(),
                )?,
                None if id == "skills" => serde_json::to_value(
                    crate::sources::skills::Settings::default(),
                )?,
                None if id == "documents" => serde_json::to_value(
                    magumu_document_reader::Settings::default(),
                )?,
                None if id == "clipboard" => serde_json::to_value(
                    magumu_tui::configuration::ClipboardSettings::default(),
                )?,
                None if id == "notifications" => serde_json::to_value(
                    magumu_tui::configuration::NotificationSettings::default(),
                )?,
                None if id == "images" => serde_json::to_value(
                    magumu_tui::configuration::ImageSettings::default(),
                )?,
                None if id == "terminal" => serde_json::to_value(
                    magumu_tui::embedded_terminal::Settings::default(),
                )?,
                None if id == "lsp" => serde_json::to_value(
                    magumu_run_controller::lsp::Settings::default(),
                )?,
                None if id == "localization" => {
                    serde_json::to_value(magumu_i18n::Settings::default())?
                }
                None if id == "mcp" => serde_json::to_value(
                    magumu_mcp_protocol::Settings::default(),
                )?,
                None if id == "network_audit" => serde_json::to_value(
                    magumu_run_controller::network_audit::Settings::default(),
                )?,
                None => serde_json::to_value(
                    magumu_knowledge::MaintenanceConfig::default(),
                )?,
            }
        };
        control
            .register(definition, Data::from_json(value).map_err(bridge)?)
            .await
            .map_err(bridge)?
            .map_err(|error| {
                Error::Configuration(format!("内置配置{id}注册失败：{error}"))
            })?;
    }
    let agent = resolve(&control, &scope, "agent").await?;
    let theme = resolve(&control, &scope, "theme").await?;
    let external_editor = resolve(&control, &scope, "external_editor").await?;
    let knowledge = resolve(&control, &scope, "knowledge").await?;
    let skills = resolve(&control, &scope, "skills").await?;
    let documents = resolve(&control, &scope, "documents").await?;
    let clipboard = resolve(&control, &scope, "clipboard").await?;
    let notifications = resolve(&control, &scope, "notifications").await?;
    let images = resolve(&control, &scope, "images").await?;
    let localization = resolve(&control, &scope, "localization").await?;
    let mcp = resolve(&control, &scope, "mcp").await?;
    let network_audit = resolve(&control, &scope, "network_audit").await?;
    Ok(InstalledConfiguration {
        execution: resolve(&control, &scope, "execution").await?,
        lsp: resolve(&control, &scope, "lsp").await?,
        terminal: resolve(&control, &scope, "terminal").await?,
        external_editor,
        _scope: scope,
        agent,
        theme,
        knowledge,
        skills,
        documents,
        clipboard,
        notifications,
        images,
        localization,
        mcp,
        network_audit,
    })
}

async fn resolve<T: JsonSchema + DeserializeOwned>(
    control: &ConfigurationControlClient,
    scope: &Scope,
    id: &str,
) -> Result<ConfigRef<T>> {
    let binder = control
        .binder(id.into())
        .await
        .map_err(bridge)?
        .map_err(configuration_error)?;
    ConfigBinding::new(binder.object)
        .map_err(bridge)?
        .resolve(&scope.context())
        .await
        .map_err(bridge)
}

/// 每个候选独立注册身份和 owner，旧 Reader 不会转向同名新实例。
/// 返回的 Scope 必须随 Prepared 保留；失败丢弃候选会自动撤回注册。
pub async fn grant(
    app: &Application,
    mut candidate: Candidate,
    view: composition_core::View,
) -> Result<(Scope, Object)> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let generation = NEXT.fetch_add(1, Ordering::Relaxed);
    candidate.definition.id =
        format!("{}.{}", candidate.definition.id, generation);
    let scope = app
        .scope_view("configuration.candidate", vec![CONTROL.into()], view)
        .await
        .map_err(bridge)?;
    let control = controller(&scope).await?;
    // 元数据直到同一publication批次成功才可见，失败撤回不修改旧实例。
    let id = candidate.definition.id.clone();
    control
        .register(
            candidate.definition,
            Data::from_json(candidate.settings).map_err(bridge)?,
        )
        .await
        .map_err(bridge)?
        .map_err(configuration_error)?;
    let binder = control
        .binder(id)
        .await
        .map_err(bridge)?
        .map_err(configuration_error)?;
    let Value::Object(object) = binder.object.into_value() else {
        return Err(Error::Protocol("本地配置 Binder 不是对象".into()));
    };
    // 工厂和派生Reader保活注册Scope，不能只由Manager记录延长其生命周期。
    let object = object
        .retain(&app.executor(), scope.context(), scope.clone())
        .map_err(bridge)?;
    Ok((scope, object))
}

async fn controller(scope: &Scope) -> Result<ConfigurationControlClient> {
    ConfigurationControlClient::new(
        scope.require(CONTROL).await.map_err(bridge)?,
        scope.context(),
    )
    .map_err(bridge)
}
fn agent_value(
    document: &Json,
    definition: &composition_config::Definition,
) -> Result<Json> {
    let schema = definition
        .schema
        .clone()
        .into_json()
        .expect("Schema is JSON");
    let mut value = serde_json::Map::new();
    for key in schema["properties"].as_object().unwrap().keys() {
        if let Some(field) = document.get(key) {
            value.insert(key.clone(), field.clone());
        }
    }
    let mut value = Json::Object(value);
    let metadata =
        magumu_run_controller::model_catalog::resolve_document(&mut value)?;
    // Reader保存物化能力，不在每次read重新读取外部目录。
    if let Some(providers) =
        value.get_mut("providers").and_then(Json::as_array_mut)
    {
        for provider in providers {
            let name = provider["name"].as_str().unwrap_or("").to_owned();
            if let Some(models) =
                provider.get_mut("models").and_then(Json::as_array_mut)
            {
                for model in models {
                    let alias = format!(
                        "{}/{}",
                        name,
                        model["name"].as_str().unwrap_or("")
                    );
                    if let Some(metadata) = metadata.get(&alias) {
                        let fields = serde_json::to_value(&metadata.metadata)?;
                        for (key, field) in
                            fields.as_object().expect("metadata object")
                        {
                            if !matches!(
                                key.as_str(),
                                "context_length" | "max_output_tokens"
                            ) {
                                model[key] = field.clone();
                            }
                        }
                    }
                }
            }
        }
    }
    value["catalogs"] = serde_json::json!([]);
    Ok(value)
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("配置装配：{error}"))
}
