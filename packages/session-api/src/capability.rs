//! 能力定义、来源和精确批准数据。
use composition_compat::ComponentValue;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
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

/// 受管候选目录合同。
pub mod service;
