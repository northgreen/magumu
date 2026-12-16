//! Agent自有配置声明；应用负责将字段挂载到严格无版本用户文件。
use super::*;

/// 同一模型响应内的工具执行策略，对齐 Pi Agent.toolExecution。
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum ToolExecution {
    /// 默认并行；工具声明要求串行时整批按调用顺序执行。
    #[default]
    Parallel,
    /// 整批工具始终按模型调用顺序执行。
    Sequential,
}

/// 角色、Provider、调度和上下文的启动设置；修改需要重启。
///
/// 不包含主题、知识维护或第三方组件设置，不能读取其他组件的配置。
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, remote = "Self")]
pub struct AgentSettings {
    /// 测试或嵌入宿主注入的固定时钟；磁盘配置无法设置。
    #[serde(skip)]
    #[schemars(skip)]
    pub runtime_time: Option<std::time::SystemTime>,
    /// 宿主已读取的显式模型层；只在程序内传递，正文随配置来源冻结。
    #[serde(skip)]
    #[schemars(skip)]
    pub model_prompt_overrides: BTreeMap<String, crate::InstructionSection>,
    /// 普通 agent 的默认推理等级；省略或 null 沿用模型参数。
    /// 摘要和 Historian 使用各自 TaskModel 设置。
    #[serde(default)]
    pub thinking: Option<magumu_knowledge::Thinking>,
    /// 受信stdio完整Agent提供者；项目来源须经宿主信任批准。
    #[serde(default)]
    pub external_agents: BTreeMap<String, super::external::ExternalAgent>,
    /// 资源申请、共享磁盘扫描与告警；配置仅在应用启动时生效。
    #[serde(default)]
    pub resources: crate::resources::ResourceSettings,
    /// 前台压缩独立模型、显式fallback和thinking；None继承当前Run模型。
    #[serde(default)]
    pub summary: magumu_knowledge::TaskModel,
    /// 按 Agent 名称装配自动压缩；省略的名称默认启用。
    /// 手动 Historian 不受此设置影响。
    #[serde(default)]
    pub automatic_compression: BTreeMap<String, bool>,
    /// 自动压缩每个候选的生成时限，默认 30000 毫秒。
    /// 正整数毫秒；null 无限等待，父取消仍等待真实排空。
    /// Provider 阶段时限独立生效；显式 Historian 沿用自身等待机制。
    #[serde(default = "compression_timeout::default_limit")]
    #[serde(deserialize_with = "compression_timeout::parse")]
    #[schemars(schema_with = "compression_timeout::schema")]
    pub compression_timeout_ms: Option<u64>,
    /// 用户工具权限策略，默认空表；agent运行状态可覆盖。
    /// 精确tool、四种effect和类型化字段条件；null表示省略condition。
    #[serde(default)]
    #[schemars(length(max = 128))]
    #[schemars(extend("examples" = [[{"id":"deny-shell","tool":"process.exec","effect":"deny"}]]))]
    pub permissions: Vec<crate::permission::Rule>,
    /// 显式分层Historian独立路由；后台Historian由knowledge.task_models控制。
    #[serde(default)]
    pub historian: magumu_knowledge::TaskModel,
    /// 启动角色；最终合成必须至少一个，权限仍由 Role::validate 检查。
    #[schemars(length(min = 1))]
    #[schemars(with = "Vec<super::roles::RawRole>")]
    pub roles: Vec<Role>,
    /// 配置所有者持有的原始稀疏声明与有效值基线；磁盘字段保持 roles。
    /// 直接修改 roles 后可调用 sync_role_declarations 重算后代。
    #[serde(skip)]
    #[schemars(skip)]
    pub role_declarations: super::roles::RoleDeclarations,
    /// 用户工具组：显式 tool/capability 成员，拒绝未知引用、环和深度超限。
    /// 配置来自可信宿主，初始组已获批准；动态组件只可提交待批准候选。
    #[serde(default)]
    pub capabilities: Vec<crate::capability::Definition>,
    /// 显式等待启动发现的外部组名；声明只预留身份，工具仍需可信批准。
    #[serde(default)]
    pub external_capabilities: Vec<String>,
    /// 首次创建及显式按默认创建时使用的角色名称；须引用 roles 中的名称。
    /// 省略或 null 选择 roles 首项；恢复历史和显式角色保持原选择。
    /// 模型由 default_model 独立选择，权限始终受所选角色约束。
    #[serde(default)]
    #[schemars(extend("examples" = ["implementer", "reviewer"]))]
    pub default_role: Option<String>,
    /// Provider 连接、Adapter 和模型预算；服务可用性在运行时检查。
    pub providers: Vec<ProviderConfig>,
    /// 自包含模型元数据目录，启动时冻结；来源冲突须显式解决。
    #[serde(default)]
    pub catalogs: Vec<crate::model_catalog::CatalogReference>,
    /// 新 agent 和缺失模型的默认 provider/model；省略时用声明顺序首项。
    /// 只按第一个斜杠分隔，目标缺失产生回退，语法错误拒绝。
    /// 运行时默认仅影响之后的选择，不修改已有 agent 或用户文件。
    #[serde(default)]
    #[schemars(
        schema_with = "crate::model_catalog::optional_reference_schema"
    )]
    #[schemars(extend("examples" = ["proxy/main", "proxy/org/model-id"]))]
    pub default_model: Option<String>,
    /// 已解析能力和逐字段来源；程序内冻结数据，不接受磁盘输入。
    #[serde(skip)]
    #[schemars(skip)]
    pub model_metadata:
        BTreeMap<String, crate::model_catalog::ResolvedMetadata>,
    /// 同时运行的 agent 数量，正整数；修改需要重启。
    #[serde(default = "parallel")]
    #[schemars(range(min = 1))]
    pub max_agents: usize,
    /// 单模型任务上限；省略或 null 无限，正整数限流。
    /// 传输信号量独立生效；修改需要重启。
    #[serde(default)]
    #[schemars(range(min = 1))]
    pub max_per_model: Option<usize>,
    /// 同批工具默认 parallel；sequential 按模型调用顺序整批串行。
    /// 工具的 parallel: false 声明也要求整批串行；显式 null 非法。
    #[serde(default)]
    pub tool_execution: ToolExecution,
    /// 每个 Run 的最大模型循环步数；省略为32，null无限，修改需要重启。
    #[serde(default = "steps")]
    #[schemars(range(min = 1))]
    pub max_steps: Option<usize>,
    /// 内部子 Run 并发与嵌套限制，复用父级权限及核心预算服务。
    #[serde(default)]
    pub subagents: crate::subagent::Settings,
    /// 可选只读支线能力，默认允许显式创建，关闭时不创建任何支线资源。
    #[serde(default)]
    pub btw: crate::btw::Settings,
    /// 精确工具名到保留调用数；不扩大硬预算，修改需要重启。
    #[serde(default)]
    #[schemars(transform = schema::retention)]
    pub tool_retention: BTreeMap<String, usize>,
    /// 显式检索与条件检查；默认不发远端请求，修改需要重启。
    #[serde(default)]
    pub retrieval: retrieval::RetrievalConfig,
    /// 启动时准备的纯转换脚本；修改需要重启。
    #[serde(default)]
    pub lua_tools: Vec<LuaToolDefinition>,
    /// 直接注入本地模型的程序内测试预算；Provider 使用自身模型预算。
    #[serde(skip, default = "budget")]
    #[schemars(skip)]
    pub context_limit: usize,
    /// 直接注入本地模型的程序内输出预留；不接受对应磁盘字段。
    #[serde(skip, default = "output")]
    #[schemars(skip)]
    pub output_reserve: usize,
}

impl AgentSettings {
    /// Resolve whether this Agent includes the automatic compression trigger.
    pub(crate) fn mounts_automatic_compression(&self, name: &str) -> bool {
        self.automatic_compression
            .get(name)
            .copied()
            .unwrap_or(true)
    }

    /// 解析编排措施的严格 JSON 设置；应用 JSONC 由应用组合根处理。
    pub fn parse(text: &str) -> Result<Self> {
        let value = composition_config::strict::parse(text)?;
        let settings: Self = serde_json::from_value(value)?;
        settings.validate()?;
        Ok(settings)
    }
    /// 替换启动 DTO 中唯一的一份所属设置，不接管其他组件字段。
    ///
    /// Reader 不承载程序内测试预算，保留宿主已注入的值。
    pub fn apply(mut self, settings: &mut Self) {
        self.context_limit = settings.context_limit;
        self.output_reserve = settings.output_reserve;
        *settings = self;
    }

    /// 校验 Agent 自有预算、角色、Provider、检索与纯转换工具。
    /// 不读取文件、不检查主题或外部组件、不发模型请求。
    pub fn validate(&self) -> Result<()> {
        compression_timeout::validate(self.compression_timeout_ms)?;
        for (name, agent) in &self.external_agents {
            if name.is_empty()
                || name.len() > 128
                || name.chars().any(char::is_control)
            {
                return Err(Error::Configuration("外部Agent名称无效".into()));
            }
            agent.validate()?;
        }
        self.resources.validate()?;
        self.subagents.validate()?;
        if self.max_agents == 0
            || self.max_per_model == Some(0)
            || self.max_steps == Some(0)
            || self
                .output_reserve
                .checked_add(1024)
                .is_none_or(|n| self.context_limit <= n)
        {
            return Err(Error::Configuration("invalid version/limits".into()));
        }
        self.validate_roles()?;
        crate::capability::validate_config(
            &self.capabilities,
            &self.external_capabilities,
            &self.roles,
        )?;
        self.default_role()?;
        crate::permission::CompiledRules::compile(&self.permissions)?;
        for route in [&self.summary, &self.historian] {
            route
                .candidates("__current__")
                .map_err(|error| Error::Configuration(error.to_string()))?;
        }
        providers::validate(&self.providers)?;
        if let Some(reference) = &self.default_model {
            crate::model_catalog::split_reference(reference).map_err(
                |error| {
                    Error::Configuration(format!("/default_model: {error}"))
                },
            )?;
        }
        self.retrieval.validate(&self.providers)?;
        self.validate_tools()
    }

    /// 解析创建入口的默认角色；显式未知引用在启动校验阶段报错。
    /// 返回配置中的原角色，保留完整工具白名单和权限位。
    pub fn default_role(&self) -> Result<&Role> {
        let role = match &self.default_role {
            Some(name) => self.roles.iter().find(|role| &role.name == name),
            None => self.roles.first(),
        };
        role.ok_or_else(|| {
            Error::Configuration(
                "/default_role: expected an existing role name".into(),
            )
        })
    }

    fn validate_roles(&self) -> Result<()> {
        let mut names = BTreeSet::new();
        for role in &self.roles {
            role.validate()?;
            if !names.insert(&role.name) {
                return Err(Error::Configuration("duplicate role".into()));
            }
        }
        if self.roles.is_empty() {
            return Err(Error::Configuration(
                "at least one role is required".into(),
            ));
        }
        Ok(())
    }

    fn validate_tools(&self) -> Result<()> {
        for (name, count) in &self.tool_retention {
            if name.is_empty()
                || name.trim() != name
                || name.chars().any(char::is_control)
                || *count > MAX_RETENTION
            {
                return Err(Error::Configuration(
                    concat!(
                        "tool_retention requires exact nonempty tool names ",
                        "and counts 0..1024"
                    )
                    .into(),
                ));
            }
        }
        let mut names = BTreeSet::new();
        for tool in &self.lua_tools {
            if tool.source.len() > MAX_LUA_SOURCE_BYTES
                || !names.insert(&tool.name)
            {
                return Err(Error::Configuration(
                    "duplicate Lua tool or source exceeds 128KiB".into(),
                ));
            }
            crate::schema::check_schema(&tool.input)?;
            crate::schema::check_schema(&tool.output)?;
        }
        Ok(())
    }

    /// 离线演示角色与同源默认限制；不配置远端 Provider。
    pub fn demo() -> Self {
        Self {
            btw: crate::btw::Settings::default(),
            runtime_time: None,
            model_prompt_overrides: BTreeMap::new(),
            external_agents: BTreeMap::new(),
            resources: Default::default(),
            summary: Default::default(),
            automatic_compression: BTreeMap::new(),
            compression_timeout_ms: compression_timeout::default_limit(),
            historian: Default::default(),
            roles: demo_roles(),
            role_declarations: Default::default(),
            capabilities: vec![],
            external_capabilities: vec![],
            default_role: None,
            providers: vec![],
            catalogs: vec![],
            default_model: None,
            thinking: None,
            model_metadata: BTreeMap::new(),
            max_agents: parallel(),
            permissions: Vec::new(),
            max_per_model: None,
            tool_execution: ToolExecution::default(),
            max_steps: steps(),
            subagents: Default::default(),
            context_limit: budget(),
            output_reserve: output(),
            tool_retention: BTreeMap::new(),
            retrieval: Default::default(),
            lua_tools: vec![],
        }
    }
}

impl serde::Serialize for AgentSettings {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::Error as _;
        let mut document = Self::serialize(self, serde_json::value::Serializer)
            .map_err(S::Error::custom)?;
        document["roles"] = self
            .role_declarations
            .document(&self.roles)
            .map_err(S::Error::custom)?;
        document.serialize(serializer)
    }
}
impl<'de> serde::Deserialize<'de> for AgentSettings {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        use serde::de::Error as _;
        let mut document = super::document::deserialize(deserializer)?;
        let role_declarations = super::roles::resolve_document(&mut document)
            .map_err(D::Error::custom)?;
        let metadata = crate::model_catalog::resolve_document(&mut document)
            .map_err(D::Error::custom)?;
        let mut settings =
            Self::deserialize(document).map_err(D::Error::custom)?;
        settings.model_metadata = metadata;
        settings.role_declarations = role_declarations;
        Ok(settings)
    }
}

fn parallel() -> usize {
    4
}
fn budget() -> usize {
    32768
}
fn output() -> usize {
    4096
}
fn steps() -> Option<usize> {
    Some(32)
}

fn demo_roles() -> Vec<Role> {
    let reader = vec![
        "fs.read",
        "fs.list",
        "fs.search",
        "agent.send",
        "group.read",
        "group.send",
        "agent.ask",
        "history.read",
        "resource.request",
        "resource.status",
        "resource.release",
        "ctx_search",
        "ctx_expand",
        "ctx_memory",
        "ctx_note",
        "tools.list",
        "tools.capabilities",
    ];
    let mut writer = reader.clone();
    writer.extend([
        "fs.patch",
        "resource.extend",
        "ctx_reduce",
        "process.exec",
        "agent.delegate",
        "task.manage",
        "subagent",
        "agent.create",
        "group.manage",
        "agent.handoff",
        "component.load",
        "component.retire",
    ]);
    vec![
        Role {
            disabled_tools: vec![],
            disabled_capabilities: vec![],
            capabilities: vec![],
            permissions: vec![],
            name: "implementer".into(),
            system_prompt: include_str!("../../prompts/implementer.md").into(),
            system_prompt_file: None,
            tools: writer.into_iter().map(str::to_owned).collect(),
            write: true,
            execute: true,
            manage: true,
            confirm_write: true,
        },
        Role {
            disabled_tools: vec![],
            disabled_capabilities: vec![],
            capabilities: vec![],
            permissions: vec![],
            name: "reviewer".into(),
            system_prompt: include_str!("../../prompts/reviewer.md").into(),
            system_prompt_file: None,
            tools: reader.into_iter().map(str::to_owned).collect(),
            write: false,
            execute: false,
            manage: false,
            confirm_write: true,
        },
    ]
}

/// 返回 Agent 所有者发布的 Draft-07 声明，不读取配置或启动业务。
pub fn agent_schema() -> serde_json::Value {
    let schema = schemars::generate::SchemaSettings::draft07()
        .into_generator()
        .into_root_schema_for::<AgentSettings>();
    serde_json::to_value(schema).expect("Schema contains JSON data")
}
