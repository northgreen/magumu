//! 启动边界的角色继承；运行时只消费已解析的 Role。
use super::*;
mod declarations;
mod trace;
pub use declarations::RoleDeclarations;

/// 内置根身份，保留给基本 agent 设施。
pub const ROOT_ROLE: &str = "Object";

/// 声明集合的合成方式；replace 从空白角色开始。
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RoleMode {
    /// 按稳定身份增量合成；显式空集合清空该字段。
    #[default]
    Merge,
    /// 用当前声明完整替换父角色的配置。
    Replace,
}

/// 三态字段保留到解析边界；显式 null 由文档边界拒绝。
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = remove_omitted_defaults)]
pub struct RawRole {
    /// 唯一角色身份，Object 保留给内置根。
    pub name: String,
    /// 缺省继承 Object；显式父级须存在。
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "String", default)]
    pub extends: Option<String>,
    /// 缺省 merge；replace 从空白声明开始。
    #[serde(default)]
    pub mode: RoleMode,
    /// 内联提示词，覆盖继承的文件来源。
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "String", default)]
    pub system_prompt: Option<String>,
    /// 文件提示词，覆盖继承的内联来源。
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "PathBuf", default)]
    pub system_prompt_file: Option<PathBuf>,
    /// 精确工具名为稳定身份，空数组清空继承。
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Vec<String>", default)]
    #[schemars(transform = schema::role_tools)]
    pub tools: Option<Vec<String>>,
    /// 工具组按名称增量合成。
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Vec<String>", default)]
    #[schemars(transform = schema::role_tools)]
    pub capabilities: Option<Vec<String>>,
    /// 权限按 Rule.id 覆盖，未涉及的规则保留。
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Vec<crate::permission::Rule>", default)]
    pub permissions: Option<Vec<crate::permission::Rule>>,
    /// 最终工具目录移除的精确名称。
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Vec<String>", default)]
    #[schemars(transform = schema::role_tools)]
    pub disabled_tools: Option<Vec<String>>,
    /// 最终展开后移除这些组的全部工具。
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Vec<String>", default)]
    #[schemars(transform = schema::role_tools)]
    pub disabled_capabilities: Option<Vec<String>>,
    /// 缺省继承，false 显式关闭写权限。
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "bool", default)]
    pub write: Option<bool>,
    /// 缺省继承，false 显式关闭执行权限。
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "bool", default)]
    pub execute: Option<bool>,
    /// 缺省继承，false 显式关闭管理权限。
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "bool", default)]
    pub manage: Option<bool>,
    /// 缺省继承，false 显式关闭写确认。
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "bool", default)]
    pub confirm_write: Option<bool>,
}

fn remove_omitted_defaults(schema: &mut schemars::Schema) {
    let Some(properties) = schema
        .get_mut("properties")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return;
    };
    for object in properties
        .values_mut()
        .filter_map(serde_json::Value::as_object_mut)
    {
        if object
            .get("default")
            .is_some_and(serde_json::Value::is_null)
        {
            object.remove("default");
        }
    }
}

fn present<'de, D, T>(
    deserializer: D,
) -> std::result::Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// 有效角色与从根到自身的合成来源；顺序与声明身份稳定。
#[derive(Clone, Debug)]
pub struct ResolvedRole {
    /// 运行时使用的确定角色。
    pub role: Role,
    /// 从 Object 至当前角色的声明身份。
    pub lineage: Vec<String>,
    /// 与合成步骤同步记录的字段来源。
    pub sources: Vec<magumu_session_api::role_inspection::RoleFieldSource>,
    /// 从根至自身的合成操作。
    pub changes: Vec<magumu_session_api::role_inspection::RoleFieldChange>,
}

fn empty_role(name: &str) -> Role {
    Role {
        name: name.into(),
        system_prompt: String::new(),
        system_prompt_file: None,
        tools: vec![],
        capabilities: vec![],
        permissions: vec![],
        disabled_tools: vec![],
        disabled_capabilities: vec![],
        write: false,
        execute: false,
        manage: false,
        confirm_write: true,
    }
}

/// 根角色提供协调、检索、自身上下文及资源状态工具。
pub fn root_role() -> Role {
    let mut role = empty_role(ROOT_ROLE);
    role.system_prompt = "协作完成任务，使用工具核验上下文与执行结果。".into();
    role.tools = [
        "agent.send",
        "group.read",
        "group.send",
        "agent.ask",
        "history.read",
        "tools.list",
        "tools.capabilities",
        "ctx_search",
        "ctx_expand",
        "ctx_memory",
        "ctx_note",
        "ctx_reduce",
        "resource.request",
        "resource.status",
        "resource.release",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    role
}

pub(crate) fn root_sources()
-> Vec<magumu_session_api::role_inspection::RoleFieldSource> {
    trace::Trace::seed(&root_role(), "builtin").sources
}

/// 解析整个有界角色图；缺父、环及重复身份均在启动时报错。
pub fn resolve(raw: &[RawRole]) -> Result<Vec<ResolvedRole>> {
    if raw.len() > 256 {
        return Err(Error::Configuration("角色数量超过256".into()));
    }
    let mut declarations = BTreeMap::new();
    for role in raw {
        if role.name == ROOT_ROLE
            || declarations.insert(role.name.clone(), role).is_some()
        {
            return Err(Error::Configuration("重复或保留的角色身份".into()));
        }
    }
    let mut cache = BTreeMap::new();
    for role in raw {
        resolve_one(&role.name, &declarations, &mut cache, &mut vec![])?;
    }
    Ok(raw.iter().map(|r| cache[&r.name].clone()).collect())
}

fn resolve_one(
    name: &str,
    raw: &BTreeMap<String, &RawRole>,
    cache: &mut BTreeMap<String, ResolvedRole>,
    path: &mut Vec<String>,
) -> Result<ResolvedRole> {
    if name == ROOT_ROLE {
        let role = root_role();
        let trace = trace::Trace::seed(&role, "builtin");
        return Ok(ResolvedRole {
            role,
            lineage: vec![ROOT_ROLE.into()],
            sources: trace.sources,
            changes: trace.changes,
        });
    }
    if let Some(role) = cache.get(name) {
        return Ok(role.clone());
    }
    if path.len() >= 16 || path.iter().any(|parent| parent == name) {
        return Err(Error::Configuration(format!(
            "角色继承环或深度超限：{name}"
        )));
    }
    let declaration = raw
        .get(name)
        .ok_or_else(|| Error::Configuration(format!("缺少父角色：{name}")))?;
    path.push(name.into());
    let parent = resolve_one(
        declaration.extends.as_deref().unwrap_or(ROOT_ROLE),
        raw,
        cache,
        path,
    )?;
    path.pop();
    if parent.lineage.len() >= 17 {
        return Err(Error::Configuration("角色继承深度超过16".into()));
    }
    let mut trace = trace::Trace {
        sources: parent.sources,
        changes: parent.changes,
    };
    let mut role = match declaration.mode {
        RoleMode::Merge => parent.role,
        RoleMode::Replace => {
            let role = empty_role(name);
            trace.reset(&role);
            role
        }
    };
    let before = role.clone();
    apply(&mut role, declaration)?;
    trace.applied(&before, &role, declaration);
    role.validate()?;
    let mut lineage = parent.lineage;
    lineage.push(name.into());
    let resolved = ResolvedRole {
        role,
        lineage,
        sources: trace.sources,
        changes: trace.changes,
    };
    cache.insert(name.into(), resolved.clone());
    Ok(resolved)
}

fn merge<T: Clone>(
    target: &mut Vec<T>,
    patch: &Option<Vec<T>>,
    identity: impl Fn(&T) -> &str,
) -> Result<()> {
    let Some(items) = patch else { return Ok(()) };
    if items.is_empty() {
        target.clear();
        return Ok(());
    }
    let mut seen = BTreeSet::new();
    for item in items {
        let key = identity(item);
        if !seen.insert(key) {
            return Err(Error::Configuration(format!("重复角色声明：{key}")));
        }
        if let Some(index) = target.iter().position(|old| identity(old) == key)
        {
            target[index] = item.clone();
        } else {
            target.push(item.clone());
        }
    }
    Ok(())
}

fn apply(role: &mut Role, raw: &RawRole) -> Result<()> {
    role.name.clone_from(&raw.name);
    if let Some(prompt) = &raw.system_prompt {
        role.system_prompt.clone_from(prompt);
        role.system_prompt_file = None;
    }
    if let Some(file) = &raw.system_prompt_file {
        if raw.system_prompt.is_some() {
            return Err(Error::Configuration("角色提示词来源冲突".into()));
        }
        role.system_prompt.clear();
        role.system_prompt_file = Some(file.clone());
    }
    merge(&mut role.tools, &raw.tools, String::as_str)?;
    merge(&mut role.capabilities, &raw.capabilities, String::as_str)?;
    merge(&mut role.permissions, &raw.permissions, |rule| {
        rule.id.as_str()
    })?;
    merge(
        &mut role.disabled_tools,
        &raw.disabled_tools,
        String::as_str,
    )?;
    merge(
        &mut role.disabled_capabilities,
        &raw.disabled_capabilities,
        String::as_str,
    )?;
    role.write = raw.write.unwrap_or(role.write);
    role.execute = raw.execute.unwrap_or(role.execute);
    role.manage = raw.manage.unwrap_or(role.manage);
    role.confirm_write = raw.confirm_write.unwrap_or(role.confirm_write);
    Ok(())
}

pub(super) fn resolve_document(
    document: &mut serde_json::Value,
) -> Result<RoleDeclarations> {
    let Some(roles) = document.get_mut("roles") else {
        return Ok(RoleDeclarations::default());
    };
    let values = roles
        .as_array()
        .ok_or_else(|| Error::Configuration("roles须为数组".into()))?;
    for value in values {
        if value.as_object().is_some_and(|object| {
            object.values().any(serde_json::Value::is_null)
        }) {
            return Err(Error::Configuration("角色字段禁止null".into()));
        }
    }
    let raw: Vec<RawRole> = serde_json::from_value(roles.clone())
        .map_err(|error| Error::Configuration(error.to_string()))?;
    let effective: Vec<Role> =
        resolve(&raw)?.into_iter().map(|r| r.role).collect();
    let declarations =
        RoleDeclarations::capture(values.clone(), effective.clone());
    *roles = serde_json::to_value(effective)
        .map_err(|error| Error::Configuration(error.to_string()))?;
    Ok(declarations)
}
