//! 可选装配契约。业务目标复用既有协议，新接口可由模块自行描述，不要求重复抄写类型绑定
use crate::*;
use composition_compat::{Contract, Shape};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct ComponentBackend(std::borrow::Cow<'static, str>);
impl ComponentBackend {
    #[allow(non_upper_case_globals)]
    pub const Lua: Self = Self(std::borrow::Cow::Borrowed("lua"));
    #[allow(non_upper_case_globals)]
    pub const Native: Self = Self(std::borrow::Cow::Borrowed("native"));
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ComponentTarget {
    /// 完整声明子图；实例输入不与解释器选项混用
    Assembly {
        definition: Box<composition_compat::assembly::AssemblyDefinition>,
        #[serde(with = "composition_compat::assembly::input_json")]
        inputs: composition_compat::Value,
        #[serde(default)]
        ui: bool,
    },
    Backend {
        language: String,
        #[serde(default = "adapter_version")]
        version: u32,
    },
    Adapter {
        api_type: String,
        #[serde(default = "default_adapter_major")]
        version: u32,
    },
    Model {
        alias: String,
    },
    Context,
    Tool {
        spec: ToolSpec,
    },
    Service {
        interface: String,
        #[serde(default)]
        contract: Option<Contract>,
        #[serde(default)]
        ui: bool,
    },
}
fn adapter_version() -> u32 {
    1
}
fn default_adapter_major() -> u32 {
    crate::components::adapter::ADAPTER_PROTOCOL_MAJOR
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentConfig {
    pub name: String,
    pub backend: ComponentBackend,
    #[serde(default = "adapter_version")]
    pub backend_version: u32,
    #[serde(default = "backend_options")]
    pub backend_options: serde_json::Value,
    #[serde(default)]
    pub limits: composition_compat::language::Limits,
    pub path: PathBuf,
    pub target: ComponentTarget,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub entry: Option<String>,
}
fn backend_options() -> serde_json::Value {
    serde_json::json!({})
}
impl ComponentConfig {
    /// 包含真实后代的所有导出，用于加载顺序、冲突检测和就绪验收
    pub fn interfaces(&self) -> Vec<String> {
        if let ComponentTarget::Assembly { definition, .. } = &self.target {
            let mut names = Vec::new();
            collect_exports(definition, &mut names);
            names
        } else {
            vec![self.interface()]
        }
    }
    pub fn load_dependencies(&self) -> Vec<String> {
        if let ComponentTarget::Assembly { definition, .. } = &self.target {
            let mut names = BTreeSet::new();
            collect_dependencies(definition, &mut names);
            for provided in self.interfaces() {
                names.remove(&provided);
            }
            return names.into_iter().collect();
        }
        let mut requires = self.requires.clone();
        if self.backend != ComponentBackend::Native {
            requires.push(
                composition_compat::language::identity(self.backend.as_str(), self.backend_version)
                    .key(),
            );
        }
        requires
    }
    pub fn is_ui(&self) -> bool {
        matches!(
            self.target,
            ComponentTarget::Service { ui: true, .. } | ComponentTarget::Assembly { ui: true, .. }
        )
    }
    pub fn contract(&self) -> Option<Contract> {
        match &self.target {
            ComponentTarget::Assembly { definition, .. } => definition.provides.first().cloned(),
            ComponentTarget::Backend { language, version } => {
                Some(composition_compat::language::contract(language, *version))
            }
            ComponentTarget::Adapter { api_type, version } => {
                Some(crate::components::adapter::contract(api_type, *version))
            }
            ComponentTarget::Model { alias } => Some(crate::components::model::contract(alias)),
            ComponentTarget::Context => Some(crate::components::context::contract()),
            ComponentTarget::Tool { spec } => Some(crate::components::tool::contract(spec)),
            ComponentTarget::Service { contract, .. } => contract.clone(),
        }
    }
    pub fn interface(&self) -> String {
        match &self.target {
            ComponentTarget::Assembly { definition, .. } => definition
                .provides
                .first()
                .map(|contract| contract.interface.key())
                .unwrap_or_default(),
            ComponentTarget::Service { interface, .. } => interface.clone(),
            _ => self.contract().expect("业务目标有固定契约").interface.key(),
        }
    }
    pub fn resolve(&mut self, base: &Path) {
        if self.path.is_relative() {
            self.path = base.join(&self.path);
        }
    }
    pub fn parse(text: &str, base: &Path) -> Result<Self> {
        let mut manifest: Self = serde_json::from_str(text)?;
        manifest.validate_for_profile(true)?;
        manifest.resolve(base);
        Ok(manifest)
    }
    pub fn validate(&self) -> Result<()> {
        self.validate_for_profile(false)
    }
    /// profile只能由宿主用户批准，manifest不能自行携带trusted布尔值
    pub fn validate_for_profile(&self, full_product: bool) -> Result<()> {
        if self.backend == ComponentBackend::Native
            && (self.backend_version != 1
                || self.backend_options != serde_json::json!({})
                || !self.limits.required().is_empty())
        {
            return Err(Error::Configuration(
                "原生引导加载器不支持解释器选项或执行预算".into(),
            ));
        }
        if self.backend_version == 0
            || self.backend.as_str().is_empty()
            || self.backend.as_str().len() > 100
            || !self
                .backend
                .as_str()
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            || !self.backend_options.is_object()
        {
            return Err(Error::Configuration("无效语言后端或选项".into()));
        }
        self.limits
            .validate()
            .map_err(|error| Error::Configuration(error.to_string()))?;
        if self.name.is_empty()
            || self.name.len() > 64
            || !self
                .name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
            || self.path.as_os_str().is_empty()
            || self.path.to_string_lossy().len() > 4096
            || self.requires.len() > 32
        {
            return Err(Error::Configuration("无效组件名称、路径或依赖数量".into()));
        }
        match &self.target {
            ComponentTarget::Assembly {
                definition,
                inputs,
                ui,
            } => {
                definition
                    .validate(inputs)
                    .map_err(|error| Error::Configuration(error.to_string()))?;
                if definition.provides.is_empty()
                    || !self.requires.is_empty()
                    || self.entry.is_some()
                {
                    return Err(Error::Configuration(
                        "assembly需至少一个根导出；依赖与入口只在definition声明".into(),
                    ));
                }
                for name in self.interfaces() {
                    validate_interface(&name)?;
                    if !full_product {
                        validate_service(&name, *ui)?;
                    }
                }
                if !full_product && assembly_requests_privileged(definition) {
                    return Err(Error::Configuration("assembly不能自授宿主控制能力".into()));
                }
            }
            ComponentTarget::Backend { language, version } => {
                if language == "native"
                    || language.is_empty()
                    || language.len() > 100
                    || !language
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                    || *version == 0
                {
                    return Err(Error::Configuration("无效语言运行时身份".into()));
                }
            }
            ComponentTarget::Model { alias } => {
                if alias.is_empty() || alias.len() > 128 {
                    return Err(Error::Configuration("无效组件模型别名".into()));
                }
            }
            ComponentTarget::Adapter { api_type, version } => {
                if api_type.is_empty()
                    || api_type.len() > 128
                    || !api_type
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
                    || *version == 0
                {
                    return Err(Error::Configuration("无效Adapter身份".into()));
                }
            }
            ComponentTarget::Tool { spec } => {
                crate::tools::validate_spec(spec)?;
                if spec.generation != 0 {
                    return Err(Error::Configuration("工具组件不能指定运行时代次".into()));
                }
            }
            ComponentTarget::Service { interface, ui, .. } if !full_product => {
                validate_service(interface, *ui)?
            }
            ComponentTarget::Service { .. } => {}
            ComponentTarget::Context => {}
        }
        let name = self.interface();
        validate_interface(&name)?;
        if let Some(descriptor) = self.contract() {
            descriptor
                .validate()
                .map_err(|error| Error::Configuration(error.to_string()))?;
            if descriptor.interface.key() != name {
                return Err(Error::Configuration("组件接口身份与契约不符".into()));
            }
            self.validate_entry(&descriptor)?;
        }
        let mut unique = BTreeSet::new();
        for required in &self.requires {
            validate_interface(required)?;
            if required == &name || !unique.insert(required) {
                return Err(Error::Configuration("组件有重复依赖或依赖自身".into()));
            }
            if !full_product && privileged(required) {
                return Err(Error::Configuration(format!(
                    "组件不能获得宿主控制接口：{required}"
                )));
            }
            if !full_product && self.is_ui() && required.starts_with("agent.") {
                return Err(Error::Configuration(
                    "界面扩展不能直接获得业务控制服务".into(),
                ));
            }
            if !full_product && !self.is_ui() && required.starts_with("ui.") {
                return Err(Error::Configuration(
                    "无界面业务组件不能依赖终端能力".into(),
                ));
            }
        }
        if self.entry.is_some()
            && (self.backend != ComponentBackend::Native
                || !matches!(self.target, ComponentTarget::Service { .. }))
        {
            return Err(Error::Configuration(
                "entry只用于原生通用服务；Lua在激活函数中初始化".into(),
            ));
        }
        Ok(())
    }
    pub fn validate_entry(&self, descriptor: &Contract) -> Result<()> {
        if let Some(entry) = &self.entry {
            let method = descriptor
                .methods
                .get(entry)
                .ok_or_else(|| Error::Configuration("入口方法不在模块契约内".into()))?;
            if method.arguments.len() != self.requires.len()
                || method.output != Shape::Null
                || method
                    .arguments
                    .iter()
                    .any(|argument| !matches!(argument, Shape::Object(_)))
            {
                return Err(Error::Configuration(
                    "入口需按requires顺序接收对象能力并返回Null".into(),
                ));
            }
        }
        Ok(())
    }
}
fn validate_service(interface: &str, ui: bool) -> Result<()> {
    if ["agent.", "api.", "app.", "application.", "composition."]
        .iter()
        .any(|prefix| interface.starts_with(prefix))
    {
        return Err(Error::Configuration(
            "系统接口只能通过对应业务目标替换".into(),
        ));
    }
    if interface.starts_with("ui.")
        && (!ui
            || interface.starts_with("ui.tool_binding_")
            || [
                "desktop",
                "desktop_control",
                "desktop_engine",
                "desktop_control_engine",
                "input",
                "terminal",
                "commands",
                "command_control",
                "agent_bridge",
                "builtin_commands",
                "workspace",
                "providers",
                "tool_presenters",
                "highlights",
                "theme",
                "theme_control",
            ]
            .iter()
            .any(|name| interface.starts_with(&format!("ui.{name}/v"))))
    {
        return Err(Error::Configuration(
            "界面基础权威不能由组件清单替换".into(),
        ));
    }
    Ok(())
}
fn privileged(name: &str) -> bool {
    name.starts_with("composition.authority_")
        || name.starts_with("composition.backend_")
        || name.starts_with("api.adapter_")
        || name.starts_with("app.")
        || name.starts_with("application.")
        || [
            "agent.coordinator",
            "agent.coordinator_engine",
            "agent.policy",
            "agent.journal",
            "agent.workspace",
            "agent.tools",
            "agent.tool_catalog",
            "agent.model_budget",
            "agent.provider_budget",
            "knowledge.semantic",
            "ui.desktop_control",
            "ui.desktop_engine",
            "ui.desktop_control_engine",
            "ui.command_control",
            "ui.theme_control",
            "ui.terminal",
            "ui.input",
            "ui.agent_bridge",
        ]
        .contains(&name.rsplit_once("/v").map_or(name, |(name, _)| name))
}

fn validate_interface(name: &str) -> Result<()> {
    let valid = name.len() <= 256
        && name.rsplit_once("/v").is_some_and(|(path, version)| {
            path.split_once('.')
                .is_some_and(|(namespace, local)| !namespace.is_empty() && !local.is_empty())
                && path
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
                && version
                    .parse::<u32>()
                    .ok()
                    .is_some_and(|major| major > 0 && major.to_string() == version)
        });
    if !valid {
        return Err(Error::Configuration(
            "依赖必须是完整接口名称和主版本".into(),
        ));
    }
    Ok(())
}
pub(super) fn validate_list(components: &[ComponentConfig]) -> Result<()> {
    if components.len() > 64 {
        return Err(Error::Configuration("组件清单最多64项".into()));
    }
    let mut names = BTreeSet::new();
    let mut provides = BTreeSet::new();
    for component in components {
        component.validate_for_profile(true)?;
        if !names.insert(&component.name)
            || component
                .interfaces()
                .into_iter()
                .any(|name| !provides.insert(name))
        {
            return Err(Error::Configuration("组件名称或提供接口重复".into()));
        }
    }
    let mut pending = components.iter().collect::<Vec<_>>();
    while !pending.is_empty() {
        let remaining = pending
            .iter()
            .flat_map(|component| component.interfaces())
            .collect::<BTreeSet<_>>();
        let before = pending.len();
        pending.retain(|component| {
            component
                .load_dependencies()
                .iter()
                .any(|required| remaining.contains(required))
        });
        if pending.len() == before {
            return Err(Error::Configuration("组件清单存在循环依赖".into()));
        }
    }
    Ok(())
}

fn collect_exports(
    definition: &composition_compat::assembly::AssemblyDefinition,
    names: &mut Vec<String>,
) {
    names.extend(
        definition
            .provides
            .iter()
            .map(|contract| contract.interface.key()),
    );
    for child in &definition.children {
        collect_exports(&child.definition, names);
    }
}

fn assembly_requests_privileged(
    definition: &composition_compat::assembly::AssemblyDefinition,
) -> bool {
    definition
        .requires
        .iter()
        .any(|contract| privileged(&contract.interface.key()))
        || definition
            .children
            .iter()
            .any(|child| assembly_requests_privileged(&child.definition))
}

fn collect_dependencies(
    definition: &composition_compat::assembly::AssemblyDefinition,
    names: &mut BTreeSet<String>,
) {
    names.insert(
        composition_compat::language::identity(
            &definition.factory.backend,
            definition.factory.version,
        )
        .key(),
    );
    names.extend(
        definition
            .requires
            .iter()
            .map(|contract| contract.interface.key()),
    );
    for child in &definition.children {
        collect_dependencies(&child.definition, names);
    }
}

#[cfg(test)]
mod appearance_tests {
    #[test]
    fn content_components_cannot_replace_appearance_authority_or_request_theme_control() {
        for interface in ["ui.highlights/v1", "ui.theme/v1", "ui.theme_control/v1"] {
            assert!(super::validate_service(interface, true).is_err());
        }
        assert!(super::privileged("ui.theme_control/v1"));
        assert!(!super::privileged("ui.highlights/v1"));
        assert!(!super::privileged("ui.theme/v1"));
    }
}
