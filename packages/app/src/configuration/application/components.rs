//! 可选装配契约。业务目标复用既有协议，新接口可由模块自行描述，不要求重复抄写类型绑定
use magumu_run_controller::*;
mod versions;
use composition_compat::{Contract, Shape};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};
pub use versions::resolve as resolve_component_versions;
const MAX_BACKEND: usize = 100;
const MAX_NAME: usize = 64;
const MAX_REQUIRES: usize = 32;
const MAX_ALIAS: usize = 128;
const MAX_PATH_BYTES: usize = 4096;
pub(super) const MAX_COMPONENTS: usize = 64;

/// 语言后端标识；保持开放字符串，不把语言名单写死在 agent
#[derive(
    Clone, Debug, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema,
)]
#[serde(transparent)]
pub struct ComponentBackend(
    #[schemars(length(min = 1, max = MAX_BACKEND), regex(pattern = r"^[A-Za-z0-9._-]+$"))]
     std::borrow::Cow<'static, str>,
);
impl ComponentBackend {
    /// Lua 后端名称，具体实现须由宿主装配
    #[allow(non_upper_case_globals)]
    pub const Lua: Self = Self(std::borrow::Cow::Borrowed("lua"));
    /// 稳定 C ABI 原生模块后端
    #[allow(non_upper_case_globals)]
    pub const Native: Self = Self(std::borrow::Cow::Borrowed("native"));
    /// 返回原始后端名称，不授予加载权限
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
/// 装配目标决定固定业务契约或开放服务契约，不改变模块信任级别
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(transform = super::schema::describe_kind)]
pub enum ComponentTarget {
    /// 完整声明子图；实例输入不与解释器选项混用
    Assembly {
        /// 显式声明的完整所有权子图
        definition: Box<composition_compat::assembly::AssemblyDefinition>,
        /// 实例输入，不是解释器选项；开放纯数据及名义值封装由
        /// assembly::input_json 解码，再按 definition.input/types 的
        /// Contract::check_arguments 校验；不允许能力对象
        #[serde(with = "composition_compat::assembly::input_json")]
        #[schemars(with = "serde_json::Value")]
        inputs: composition_compat::Value,
        /// 是否应用 UI 能力限制
        #[serde(default)]
        ui: bool,
    },
    /// 提供显式语言后端工厂
    Backend {
        /// 被支持的语言名
        #[schemars(
            length(min = 1, max = MAX_BACKEND),
            regex(pattern = r"^[A-Za-z0-9._-]+$")
        )]
        language: String,
        /// 后端协议 major
        #[serde(default = "adapter_version")]
        #[schemars(range(min = 1))]
        version: u32,
    },
    /// 提供 Provider 选择的 API type 工厂
    Adapter {
        /// API type 身份
        #[schemars(
            length(min = 1, max = MAX_ALIAS),
            regex(pattern = r"^[A-Za-z0-9._-]+$")
        )]
        api_type: String,
        /// Adapter 工厂协议 major
        #[serde(default = "default_adapter_major")]
        #[schemars(range(min = 1))]
        version: u32,
    },
    /// 提供完整模型服务，不覆盖 Provider 模型身份
    Model {
        /// 本地模型别名，最多 128 UTF-8 字节；字节预算由 validate 核对
        #[schemars(length(min = 1, max = MAX_ALIAS))]
        alias: String,
    },
    /// 提供固定的上下文管线服务
    Context,
    /// 提供版本化工具服务
    Tool {
        /// 工具说明、Schema、权限和代次声明
        spec: ToolSpec,
    },
    /// 提供开放类型化服务
    Service {
        /// 完整接口身份
        interface: String,
        /// 可选显式契约；None 从模块描述取得
        #[serde(default)]
        contract: Option<Contract>,
        /// 是否作为 UI 伴随服务限制其依赖
        #[serde(default)]
        ui: bool,
    },
}
fn adapter_version() -> u32 {
    1
}
fn default_adapter_major() -> u32 {
    magumu_run_controller::components::adapter::ADAPTER_PROTOCOL_MAJOR
}
/// 严格组件清单；所有权、依赖和目标契约在装配前验证。
/// 信任授权、native 的空选项/限制、Assembly 整图依赖/入口及工具代次，
/// 由 ComponentConfig::validate_for_profile 和宿主装配边界核对
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComponentConfig {
    /// 组件实例名称
    #[schemars(
        length(min = 1, max = MAX_NAME),
        regex(pattern = r"^[A-Za-z0-9._-]+$")
    )]
    pub name: String,
    /// 加载语言后端，不决定信任授权
    pub backend: ComponentBackend,
    /// 解释器后端协议 major；省略时从明确发布或 requires 唯一解析。
    #[serde(default = "adapter_version")]
    #[schemars(range(min = 1))]
    pub backend_version: u32,
    /// 由后端 Description.options 的 OptionsSchema 校验的纯数据选项；
    /// 原生引导后端只接受空对象，由 validate_for_profile 核对
    #[serde(default = "backend_options")]
    #[schemars(with = "std::collections::BTreeMap<String, serde_json::Value>")]
    pub backend_options: serde_json::Value,
    /// 调用的指令/时间/内存等限制
    #[serde(default)]
    pub limits: composition_compat::language::Limits,
    /// 相对配置来源解析的模块路径，最多 4096 UTF-8 字节；
    /// 字节预算由 validate_for_profile 核对
    #[schemars(length(min = 1, max = MAX_PATH_BYTES))]
    pub path: PathBuf,
    /// 导出目标与契约
    pub target: ComponentTarget,
    /// 模块显式业务依赖，Assembly 由其整图声明
    #[serde(default)]
    #[schemars(length(max = MAX_REQUIRES), extend("uniqueItems" = true))]
    pub requires: Vec<String>,
    /// 可选入口导出；Assembly 不重复声明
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
    /// 返回加载顺序依赖，包含语言工厂；整图内部已提供的接口不作为外部依赖
    pub fn required_load_dependencies(&self) -> Vec<String> {
        self.declared_dependencies(true)
    }
    /// 返回所有声明的可访问接口，包含可选依赖。
    pub fn all_declared_dependencies(&self) -> Vec<String> {
        self.declared_dependencies(false)
    }
    fn declared_dependencies(&self, required_only: bool) -> Vec<String> {
        if let ComponentTarget::Assembly { definition, .. } = &self.target {
            let mut names = BTreeSet::new();
            collect_dependencies(
                definition,
                &mut names,
                required_only,
                self.backend != ComponentBackend::Native,
            );
            for provided in self.interfaces() {
                names.remove(&provided);
            }
            return names.into_iter().collect();
        }
        let mut requires = self.requires.clone();
        if self.backend != ComponentBackend::Native {
            requires.push(
                composition_compat::language::identity(
                    self.backend.as_str(),
                    self.backend_version,
                )
                .key(),
            );
        }
        requires
    }
    /// 是否按 UI profile 限制能力，不以模块文件名猜测
    pub fn is_ui(&self) -> bool {
        matches!(
            self.target,
            ComponentTarget::Service { ui: true, .. }
                | ComponentTarget::Assembly { ui: true, .. }
        )
    }
    /// 返回目标可静态确定的契约；开放服务可为 None，Assembly 仅查看根首个导出
    ///
    /// 整树导出必须使用 interfaces，不能用本方法判断后代是否存在服务
    pub fn contract(&self) -> Option<Contract> {
        match &self.target {
            ComponentTarget::Assembly { definition, .. } => {
                definition.provides.first().cloned()
            }
            ComponentTarget::Backend { language, version } => {
                Some(composition_compat::language::contract(language, *version))
            }
            ComponentTarget::Adapter { api_type, version } => {
                Some(magumu_run_controller::components::adapter::contract(
                    api_type, *version,
                ))
            }
            ComponentTarget::Model { alias } => {
                Some(magumu_run_controller::components::model::contract(alias))
            }
            ComponentTarget::Context => {
                Some(magumu_run_controller::components::context::contract())
            }
            ComponentTarget::Tool { spec } => {
                Some(magumu_run_controller::components::tool::contract(spec))
            }
            ComponentTarget::Service { contract, .. } => contract.clone(),
        }
    }
    /// 返回主接口；Assembly 取整树首个导出，验证前空导出返回空字符串
    pub fn interface(&self) -> String {
        match &self.target {
            ComponentTarget::Assembly { .. } => {
                self.interfaces().into_iter().next().unwrap_or_default()
            }
            ComponentTarget::Service { interface, .. } => interface.clone(),
            _ => self.contract().expect("业务目标有固定契约").interface.key(),
        }
    }
    /// 仅把相对模块路径接到 base，不执行 I/O 或授予目录信任
    pub fn resolve(&mut self, base: &Path) {
        if self.path.is_relative() {
            self.path = base.join(&self.path);
        }
    }
    /// 按完整产品 profile 解析清单并相对 base 解析路径；失败为 Configuration
    pub fn parse(text: &str, base: &Path) -> Result<Self> {
        let mut manifest: Self = serde_json::from_str(text)?;
        manifest.validate_for_profile(true)?;
        manifest.resolve(base);
        Ok(manifest)
    }
    /// 验证受限 profile 的声明和依赖；不加载模块或自行批准信任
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
            || self.backend.as_str().len() > MAX_BACKEND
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
            || self.name.len() > MAX_NAME
            || !self.name.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || b"._-".contains(&byte)
            })
            || self.path.as_os_str().is_empty()
            || self.path.to_string_lossy().len() > MAX_PATH_BYTES
            || self.requires.len() > MAX_REQUIRES
        {
            return Err(Error::Configuration(
                "无效组件名称、路径或依赖数量".into(),
            ));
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
                if self.interfaces().is_empty()
                    || !self.requires.is_empty()
                    || self.entry.is_some()
                {
                    return Err(Error::Configuration(
                        "assembly整图需至少一个导出；依赖与入口只在definition声明".into(),
                    ));
                }
                for name in self.interfaces() {
                    validate_interface(&name)?;
                    if !full_product {
                        validate_service(&name, *ui)?;
                    }
                }
                if !full_product && assembly_requests_privileged(definition) {
                    return Err(Error::Configuration(
                        "assembly不能自授宿主控制能力".into(),
                    ));
                }
            }
            ComponentTarget::Backend { language, version } => {
                if language == "native"
                    || language.is_empty()
                    || language.len() > MAX_BACKEND
                    || !language.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || b"._-".contains(&b)
                    })
                    || *version == 0
                {
                    return Err(Error::Configuration(
                        "无效语言运行时身份".into(),
                    ));
                }
            }
            ComponentTarget::Model { alias } => {
                if alias.is_empty() || alias.len() > MAX_ALIAS {
                    return Err(Error::Configuration(
                        "无效组件模型别名".into(),
                    ));
                }
            }
            ComponentTarget::Adapter { api_type, version } => {
                if api_type.is_empty()
                    || api_type.len() > MAX_ALIAS
                    || !api_type.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || b"._-".contains(&byte)
                    })
                    || *version == 0
                {
                    return Err(Error::Configuration("无效Adapter身份".into()));
                }
            }
            ComponentTarget::Tool { spec } => {
                magumu_run_controller::validate_tool_declaration(spec)?;
                if spec.generation != 0 {
                    return Err(Error::Configuration(
                        "工具组件不能指定运行时代次".into(),
                    ));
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
                return Err(Error::Configuration(
                    "组件接口身份与契约不符".into(),
                ));
            }
            self.validate_entry(&descriptor)?;
        }
        let mut unique = BTreeSet::new();
        for required in &self.requires {
            validate_interface(required)?;
            if required == &name || !unique.insert(required) {
                return Err(Error::Configuration(
                    "组件有重复依赖或依赖自身".into(),
                ));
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
    /// 核对模块实际 descriptor 与声明目标；身份或指纹不匹配为 Configuration
    pub fn validate_entry(&self, descriptor: &Contract) -> Result<()> {
        if let Some(entry) = &self.entry {
            let method = descriptor.methods.get(entry).ok_or_else(|| {
                Error::Configuration("入口方法不在模块契约内".into())
            })?;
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
    if privileged(interface)
        || ["agent.", "api.", "app.", "application.", "composition."]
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
                "localization",
                "localization_control",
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
            "agent.context_inspection",
            "agent.tool_inspection",
            "agent.role_inspection",
            "agent.resource_budget",
            "agent.context_tools",
            "agent.policy",
            "agent.permission_control",
            "agent.acp_provider",
            "agent.journal",
            "agent.workspace",
            "agent.path_catalog",
            "agent.model_directory_control",
            "agent.tools",
            "agent.tool_catalog",
            "agent.model_budget",
            "agent.provider_budget",
            "knowledge.semantic",
            // 审计包含跨agent的请求正文与凭据过滤状态，仅可信宿主可管理。
            "network.audit",
            // 目录可选择真实仓库，读写能力必须分别由可信宿主授予。
            "vcs.directory",
            "vcs.writable_directory",
            "configuration.control",
            "ui.desktop_control",
            "ui.desktop_engine",
            "ui.desktop_control_engine",
            "ui.command_control",
            "ui.theme_control",
            "ui.localization_control",
            "ui.terminal",
            "ui.input",
            "ui.agent_bridge",
        ]
        .contains(&name.rsplit_once("/v").map_or(name, |(name, _)| name))
}

fn validate_interface(name: &str) -> Result<()> {
    let valid = name.len() <= 256
        && name.rsplit_once("/v").is_some_and(|(path, version)| {
            path.split_once('.').is_some_and(|(namespace, local)| {
                !namespace.is_empty() && !local.is_empty()
            }) && path.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || b"._-".contains(&byte)
            }) && version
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
    if components.len() > MAX_COMPONENTS {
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
                .required_load_dependencies()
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
        .any(|requirement| privileged(&requirement.target.interface.key()))
        || definition
            .children
            .iter()
            .any(|child| assembly_requests_privileged(&child.definition))
}

fn collect_dependencies(
    definition: &composition_compat::assembly::AssemblyDefinition,
    names: &mut BTreeSet<String>,
    required_only: bool,
    include_factories: bool,
) {
    if include_factories {
        names.insert(
            composition_compat::language::identity(
                &definition.factory.backend,
                definition.factory.version,
            )
            .key(),
        );
    }
    names.extend(
        definition
            .requires
            .iter()
            .filter(|requirement| {
                !required_only
                    || requirement.presence
                        == composition_compat::Presence::Required
            })
            .map(|requirement| requirement.target.interface.key()),
    );
    for child in &definition.children {
        collect_dependencies(
            &child.definition,
            names,
            required_only,
            include_factories,
        );
    }
}

#[cfg(test)]
mod appearance_tests {
    #[test]
    fn content_components_cannot_replace_appearance_authority_or_request_theme_control()
     {
        for interface in
            ["ui.highlights/v1", "ui.theme/v1", "ui.theme_control/v1"]
        {
            assert!(super::validate_service(interface, true).is_err());
        }
        assert!(super::privileged("ui.theme_control/v1"));
        assert!(!super::privileged("ui.highlights/v1"));
        assert!(!super::privileged("ui.theme/v1"));
    }
}
