//! 工具选择目录：显式成员、版本来源和可信发布，权限位始终独立检查。
mod builtin;
mod resolver;
pub mod service;
#[cfg(test)]
mod tests;

use crate::{Error, Result, Role};
use composition_compat::ComponentValue;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

/// 能力成员的真实类型；展示文案从未参与名称解析。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    JsonSchema,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[serde(
    tag = "kind",
    content = "name",
    rename_all = "snake_case",
    deny_unknown_fields
)]
#[schemars(transform = member_schema)]
#[component_value(name = "agent.capability_member", version = 1)]
pub enum Member {
    /// 精确工具名，实际注册代次在请求准备时冻结。
    Tool(String),
    /// 精确能力名，递归展开并保留来源链。
    Capability(String),
}

/// serde 的相邻标记没有 Rust 字段，说明仍取自同一变体文档。
fn member_schema(schema: &mut schemars::Schema) {
    let Some(branches) = schema.get_mut("oneOf").and_then(|v| v.as_array_mut())
    else {
        return;
    };
    for branch in branches {
        let description = branch
            .get("description")
            .cloned()
            .unwrap_or_else(|| "精确成员身份".into());
        for name in ["kind", "name"] {
            if let Some(field) = branch
                .get_mut("properties")
                .and_then(|properties| properties.get_mut(name))
                .and_then(|field| field.as_object_mut())
            {
                field.insert("description".into(), description.clone());
            }
        }
    }
}

/// 配置与外部组件共用的能力定义。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    JsonSchema,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[serde(deny_unknown_fields)]
#[schemars(extend("examples" = [{
    "name": "user.review",
    "description": "只读复核",
    "members": [{"kind": "capability", "name": "builtin.read"}]
}]))]
#[component_value(name = "agent.capability_definition", version = 1)]
pub struct Definition {
    /// 稳定名称；builtin.* 与 user.* 由可信宿主保留。
    pub name: String,
    /// 中文用途说明，仅作展示。
    pub description: String,
    /// 按声明顺序展开的工具、能力或混合集合。
    pub members: Vec<Member>,
}

/// 来源中的一个已批准能力版本。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.capability_source", version = 1)]
pub struct Source {
    /// 精确能力名。
    pub name: String,
    /// 宿主批准修订；精确恢复可复用，注册身份由instance独立区分。
    pub revision: u64,
    /// 本进程注册实例；恢复相同批准也无法将旧Run转交新owner。
    #[serde(default)]
    pub instance: u64,
}

/// 去重工具与所有显式来源链；空链表示角色 tools 直接授予。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.resolved_tool", version = 1)]
pub struct ResolvedTool {
    /// 精确工具名。
    pub name: String,
    /// 有序去重来源链。
    pub sources: Vec<Vec<Source>>,
}

/// 一次统一展开的不可变结果，可保存到请求审计记录。
#[derive(
    Clone,
    Debug,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.tool_selection", version = 1)]
pub struct Selection {
    /// 稳定首次出现顺序的工具清单。
    pub tools: Vec<ResolvedTool>,
}
impl Selection {
    /// 工具是否由任意已批准链选中。
    pub fn contains(&self, name: &str) -> bool {
        self.tools.iter().any(|tool| tool.name == name)
    }
    /// 保留声明次序的精确工具名。
    pub fn names(&self) -> Vec<String> {
        self.tools.iter().map(|tool| tool.name.clone()).collect()
    }
    /// 冻结授权和实时授权须至少共享一条完整来源链。
    pub fn retains(&self, frozen: &Self, name: &str) -> bool {
        self.tools
            .iter()
            .find(|tool| tool.name == name)
            .is_some_and(|live| {
                frozen
                    .tools
                    .iter()
                    .find(|tool| tool.name == name)
                    .is_some_and(|old| {
                        old.sources
                            .iter()
                            .any(|source| live.sources.contains(source))
                    })
            })
    }
}

#[derive(Clone)]
struct Entry {
    instance: u64,
    pending: bool,
    definition: Definition,
    revision: u64,
    approved: bool,
    live: bool,
    owner: Option<composition_core::BindingId>,
}
#[derive(Default)]
struct State {
    restored: BTreeMap<String, Grant>,
    runtime: Option<composition_core::Runtime>,
    entries: BTreeMap<String, Entry>,
    next: u64,
}
/// 宿主的实时解析视图；外部组件仅取得 service 协议，无法持有此权威。
#[derive(Clone, Default)]
pub struct Directory(Rc<RefCell<State>>);
impl Directory {
    /// 从可信配置建立初始目录；外部注册后仍须可信批准。
    pub fn new(definitions: &[Definition]) -> Result<Self> {
        Self::with_external(definitions, &[])
    }
    /// 显式声明等待启动发现的外部组，尚未发布时选择为空；拼错的其他名字仍拒绝。
    /// 声明只预留身份，无法批准随后发现的任何工具。
    pub fn with_external(
        definitions: &[Definition],
        external: &[String],
    ) -> Result<Self> {
        let directory = Self::default();
        for name in external {
            let definition = Definition {
                name: name.clone(),
                description: "等待外部提供者发现".into(),
                members: vec![],
            };
            resolver::validate_definition(&definition)?;
            if name.starts_with("builtin.")
                || name.starts_with("user.")
                || directory.0.borrow().entries.contains_key(name)
            {
                return Err(Error::Configuration(
                    "非法或重复外部能力声明".into(),
                ));
            }
            directory.0.borrow_mut().entries.insert(
                name.clone(),
                Entry {
                    instance: 0,
                    definition,
                    revision: 0,
                    approved: false,
                    live: false,
                    owner: None,
                    pending: true,
                },
            );
        }
        for definition in builtin::definitions()
            .into_iter()
            .chain(definitions.iter().cloned())
        {
            let mut state = directory.0.borrow_mut();
            if state.entries.contains_key(&definition.name) {
                return Err(Error::Configuration("能力名称冲突".into()));
            }
            resolver::validate_definition(&definition)?;
            state.next += 1;
            let revision = state.next;
            state.entries.insert(
                definition.name.clone(),
                Entry {
                    instance: revision,
                    definition,
                    revision,
                    approved: true,
                    live: true,
                    owner: None,
                    pending: false,
                },
            );
        }
        directory.validate()?;
        Ok(directory)
    }
    /// 检查整个已批准图，未知引用、环与深度超限均返回显式错误。
    pub fn validate(&self) -> Result<()> {
        let state = self.0.borrow();
        for entry in state
            .entries
            .values()
            .filter(|entry| entry.approved && entry.live)
        {
            resolver::resolve(
                &state.entries,
                &[],
                std::slice::from_ref(&entry.definition.name),
            )?;
        }
        Ok(())
    }
    /// tools 先于 capabilities；深度优先、稳定去重并保存每条来源链。
    pub fn resolve(&self, role: &Role) -> Result<Selection> {
        resolver::resolve_role(&self.0.borrow().entries, role, false)
    }
    /// 可信发布精确候选版本；批准前完整校验，失败保留原状态。
    /// 此 Rust 句柄只由宿主保存，普通扩展协议没有 approve 方法。
    pub(crate) fn approve(&self, name: &str, revision: u64) -> Result<()> {
        let mut candidate = self.0.borrow().entries.clone();
        let entry = candidate
            .get_mut(name)
            .ok_or_else(|| Error::Unknown(name.into()))?;
        if entry.revision != revision || !entry.live {
            return Err(Error::Conflict {
                expected: revision,
                actual: entry.revision,
            });
        }
        entry.approved = true;
        for entry in candidate
            .values()
            .filter(|entry| entry.approved && entry.live)
        {
            resolver::resolve(
                &candidate,
                &[],
                std::slice::from_ref(&entry.definition.name),
            )?;
        }
        self.0.borrow_mut().entries = candidate;
        Ok(())
    }
}

/// 检查点保存的精确批准内容；重连只恢复相同定义，新增成员必须另行批准。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.capability_grant", version = 1)]
pub struct Grant {
    /// 获批内容，说明变化也要求重新审查。
    pub definition: Definition,
    /// 宿主发布修订。
    pub revision: u64,
}
impl Directory {
    pub(crate) fn grant(&self, name: &str, revision: u64) -> Result<Grant> {
        let state = self.0.borrow();
        let entry = state
            .entries
            .get(name)
            .ok_or_else(|| Error::Unknown(name.into()))?;
        if entry.revision != revision || !entry.live || entry.owner.is_none() {
            return Err(Error::InvalidTransition(
                "能力候选已失效或为静态配置".into(),
            ));
        }
        Ok(Grant {
            definition: entry.definition.clone(),
            revision,
        })
    }
    pub(crate) fn restore(&self, grants: &[Grant]) {
        let mut state = self.0.borrow_mut();
        for grant in grants {
            state.next = state.next.max(grant.revision);
            if let Some(entry) = state.entries.get_mut(&grant.definition.name)
                && entry.owner.is_some()
                && entry.definition == grant.definition
                && entry.live
            {
                entry.revision = grant.revision;
                entry.approved = true;
                // 已恢复到当前注册实例，凭证不能再授予后来同名的新owner。
                state.restored.remove(&grant.definition.name);
                continue;
            }
            // 仅尚未注册的定义可以等待首次认领；已退役或不匹配的实例不继承。
            let undiscovered = state
                .entries
                .get(&grant.definition.name)
                .is_none_or(|entry| {
                    entry.instance == 0 && entry.owner.is_none() && !entry.live
                });
            if undiscovered {
                state
                    .restored
                    .insert(grant.definition.name.clone(), grant.clone());
            }
        }
    }
    pub(crate) fn revoke(&self, name: &str) -> Result<()> {
        let mut state = self.0.borrow_mut();
        let entry = state
            .entries
            .get_mut(name)
            .ok_or_else(|| Error::Unknown(name.into()))?;
        if entry.owner.is_none() {
            return Err(Error::InvalidTransition(
                "静态能力应通过配置或角色撤销".into(),
            ));
        }
        entry.approved = false;
        state.restored.remove(name);
        Ok(())
    }
}

/// 配置阶段与运行时使用相同解析器，拒绝拼写错误和非法图。
pub fn validate_config(
    definitions: &[Definition],
    external: &[String],
    roles: &[Role],
) -> Result<()> {
    let directory = Directory::with_external(definitions, external)?;
    for definition in definitions {
        if definition.name.starts_with("builtin.") {
            return Err(Error::Configuration("builtin能力命名空间保留".into()));
        }
    }
    for role in roles {
        resolver::resolve_role(&directory.0.borrow().entries, role, true)?;
    }
    Ok(())
}
