use super::{invalid, valid_name};
use next_agent::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
pub type NodeId = u64;
/// 尺寸以终端单元格计；Auto由内容测量，Flex参与父容器剩余空间分配
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.scene.size", version = 2)]
pub enum Size {
    #[default]
    Auto,
    Cells {
        value: u16,
    },
    Flex {
        weight: u16,
    },
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.scene.align", version = 2)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
    Stretch,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.scene.geometry", version = 2)]
pub struct Geometry {
    #[serde(default)]
    pub width: Size,
    #[serde(default)]
    pub height: Size,
    #[serde(default)]
    pub min_width: u16,
    #[serde(default)]
    pub min_height: u16,
    #[serde(default)]
    pub max_width: Option<u16>,
    #[serde(default)]
    pub max_height: Option<u16>,
    #[serde(default)]
    pub align: Align,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.scene.run", version = 2)]
pub struct Run {
    pub text: String,
    #[serde(default)]
    pub highlight: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.scene.overflow", version = 2)]
pub enum Overflow {
    #[default]
    Wrap,
    WordWrap,
    Clip,
    Ellipsis,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.scene.content", version = 2)]
pub enum Content {
    Text {
        runs: Vec<Run>,
        #[serde(default)]
        overflow: Overflow,
    },
    Row {
        children: Vec<NodeId>,
        #[serde(default)]
        gap: u16,
    },
    Column {
        children: Vec<NodeId>,
        #[serde(default)]
        gap: u16,
    },
    Box {
        child: NodeId,
        #[serde(default)]
        padding: u16,
        #[serde(default)]
        border: bool,
    },
    /// 这里只描述可滚动区域；offset/follow属于每个Window，不能写进共享树
    Scroll { child: NodeId },
}
impl Content {
    pub fn children(&self) -> &[NodeId] {
        match self {
            Self::Text { .. } => &[],
            Self::Row { children, .. } | Self::Column { children, .. } => children,
            Self::Box { child, .. } | Self::Scroll { child } => std::slice::from_ref(child),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.scene.node", version = 2)]
pub struct Node {
    pub id: NodeId,
    #[serde(default)]
    pub click: Option<Action>,
    #[serde(default)]
    pub highlight: Option<String>,
    #[serde(default)]
    pub geometry: Geometry,
    pub content: Content,
}
/// 节点只声明语义动作，不携带回调或宿主控制能力；权限在Surface提交和实际点击时复核
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Action {
    pub id: String,
    pub version: u32,
    pub arguments: serde_json::Value,
}
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.scene.action", version = 2)]
struct ActionData {
    id: String,
    version: u32,
    arguments: crate::components::data_tree::DataTree,
}
impl composition_compat::ComponentValue for Action {
    fn shape(types: &mut BTreeMap<String, composition_compat::Shape>) -> composition_compat::Shape {
        ActionData::shape(types)
    }
    fn into_value(self) -> composition_compat::Result<composition_compat::Value> {
        ActionData {
            id: self.id,
            version: self.version,
            arguments: crate::components::data_tree::DataTree(self.arguments),
        }
        .into_value()
    }
    fn from_value(value: composition_compat::Value) -> composition_compat::Result<Self> {
        let data = ActionData::from_value(value)?;
        Ok(Self {
            id: data.id,
            version: data.version,
            arguments: data.arguments.0,
        })
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.scene.edit", version = 2)]
pub enum Edit {
    Put { node: Node },
    Remove { id: NodeId },
    Root { id: NodeId },
    Clear,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.scene.batch", version = 2)]
pub struct Batch {
    pub revision: u64,
    pub edits: Vec<Edit>,
}
impl Batch {
    /// 类型化批次保留载荷预算，不为检查长度编码成文本
    pub(crate) fn payload_size(&self) -> usize {
        self.edits.iter().fold(32usize, |size, edit| {
            let bytes = match edit {
                Edit::Put { node } => node.payload_size(),
                _ => 32,
            };
            size.saturating_add(bytes)
        })
    }
}
impl Node {
    fn payload_size(&self) -> usize {
        let content = match &self.content {
            Content::Text { runs, .. } => runs.iter().fold(0usize, |n, run| {
                n.saturating_add(crate::components::data_tree::string_size(&run.text))
                    .saturating_add(run.highlight.as_ref().map_or(0, String::len))
                    .saturating_add(
                        run.groups
                            .iter()
                            .map(|group| crate::components::data_tree::string_size(group))
                            .sum::<usize>(),
                    )
                    .saturating_add(64)
            }),
            Content::Row { children, .. } | Content::Column { children, .. } => {
                children.len().saturating_mul(24)
            }
            _ => 64,
        };
        let action = self.click.as_ref().map_or(0, |action| {
            action
                .id
                .len()
                .saturating_add(crate::components::data_tree::size(&action.arguments))
        });
        512usize
            .saturating_add(content)
            .saturating_add(action)
            .saturating_add(self.highlight.as_ref().map_or(0, String::len))
    }
}
/// 不可变节点共享内容；克隆树快照不复制文本。父索引是布局失效与命中回溯的共同依据
#[derive(Clone, Debug, Default)]
pub struct Tree {
    pub(crate) identity: Arc<()>,
    revision: u64,
    root: Option<NodeId>,
    nodes: BTreeMap<NodeId, Arc<Node>>,
    parents: BTreeMap<NodeId, NodeId>,
    high_water: NodeId,
    versions: BTreeMap<NodeId, u64>,
    // 不可变节点的局部校验可复用；图结构和当前声明能力仍在每批更新时检查
    checks: Arc<std::sync::Mutex<BTreeMap<NodeId, Arc<NodeCheck>>>>,
}
#[derive(Clone, Debug)]
struct NodeCheck {
    node: Arc<Node>,
    bytes: usize,
    groups: BTreeSet<String>,
}
impl NodeCheck {
    fn groups(node: &Node) -> BTreeSet<String> {
        let mut groups = node.highlight.iter().cloned().collect::<BTreeSet<_>>();
        if let Content::Text { runs, .. } = &node.content {
            for run in runs {
                groups.extend(run.highlight.iter().cloned());
                groups.extend(run.groups.iter().cloned());
            }
        }
        groups
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub revision: u64,
    pub dirty: BTreeSet<NodeId>,
}
impl Tree {
    /// 读取语义原文，不包含布局补出的空格、边框或主题数据
    pub fn text(&self) -> String {
        let mut lines = Vec::new();
        let mut pending = self.root.into_iter().collect::<Vec<_>>();
        while let Some(id) = pending.pop() {
            let node = &self.nodes[&id];
            if let Content::Text { runs, .. } = &node.content {
                lines.push(runs.iter().map(|run| run.text.as_str()).collect::<String>());
            }
            pending.extend(node.content.children().iter().rev().copied());
        }
        lines.join("\n")
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn layout_version(&self, id: NodeId) -> Option<u64> {
        self.versions.get(&id).copied()
    }
    pub fn root(&self) -> Option<NodeId> {
        self.root
    }
    pub fn node(&self, id: NodeId) -> Option<&Arc<Node>> {
        self.nodes.get(&id)
    }
    pub fn nodes(&self) -> impl Iterator<Item = &Arc<Node>> {
        self.nodes.values()
    }
    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.parents.get(&id).copied()
    }
    pub fn len(&self) -> usize {
        self.nodes.len()
    }
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
    /// 在候选快照上校验整批操作；失败既不改节点，也不推进revision
    pub fn apply(&mut self, batch: Batch, groups: &BTreeSet<String>) -> Result<Commit> {
        self.apply_limited(batch, groups, 4096, 8192)
    }
    /// 已校验Document的源行节点；独立预算不扩大公开Surface的4096节点边界
    pub(crate) fn apply_document(
        mut self,
        batch: Batch,
        groups: &BTreeSet<String>,
    ) -> Result<Self> {
        if batch.revision != self.revision || batch.edits.len() > 131_076 {
            return Err(invalid("Document显示树批次无效"));
        }
        let revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| invalid("显示树revision耗尽"))?;
        let previous_high_water = self.high_water;
        for edit in batch.edits {
            match edit {
                Edit::Put { node } => {
                    if !self.nodes.contains_key(&node.id) && node.id <= previous_high_water {
                        return Err(invalid("显示节点ID已退役或未单调递增"));
                    }
                    self.high_water = self.high_water.max(node.id);
                    self.versions.insert(node.id, revision);
                    self.nodes.insert(node.id, Arc::new(node));
                }
                Edit::Remove { id } => {
                    self.nodes.remove(&id);
                    self.versions.remove(&id);
                }
                Edit::Root { id } => self.root = Some(id),
                Edit::Clear => return Err(invalid("Document适配器不能清空场景身份")),
            }
        }
        self.parents = self.validate(groups, 65_538)?;
        self.revision = revision;
        Ok(self)
    }
    fn apply_limited(
        &mut self,
        batch: Batch,
        groups: &BTreeSet<String>,
        max_nodes: usize,
        max_edits: usize,
    ) -> Result<Commit> {
        if batch.revision != self.revision {
            return Err(invalid("显示树revision不匹配"));
        }
        if batch.edits.len() > max_edits {
            return Err(invalid("显示树更新超过8192项"));
        }
        let mut next = self.clone();
        let mut dirty = BTreeSet::new();
        for edit in batch.edits {
            match edit {
                Edit::Put { node } => {
                    if !self.nodes.contains_key(&node.id) && node.id <= self.high_water {
                        return Err(invalid("显示节点ID已退役或未单调递增"));
                    }
                    next.high_water = next.high_water.max(node.id);
                    if self
                        .nodes
                        .get(&node.id)
                        .is_none_or(|old| old.as_ref() != &node)
                    {
                        dirty.insert(node.id);
                    }
                    next.nodes.insert(node.id, Arc::new(node));
                }
                Edit::Remove { id } => {
                    if next.nodes.remove(&id).is_none() {
                        return Err(invalid("删除的显示节点不存在"));
                    }
                    dirty.insert(id);
                }
                Edit::Root { id } => {
                    if next.root != Some(id) {
                        dirty.insert(id);
                        if let Some(old) = next.root {
                            dirty.insert(old);
                        }
                    }
                    next.root = Some(id);
                }
                Edit::Clear => {
                    dirty.extend(next.nodes.keys().copied());
                    next.nodes.clear();
                    next.root = None;
                }
            }
        }
        next.parents = next.validate(groups, max_nodes)?;
        for id in dirty.clone() {
            mark_ancestors(id, &self.parents, &mut dirty);
            mark_ancestors(id, &next.parents, &mut dirty);
        }
        next.revision = next
            .revision
            .checked_add(1)
            .ok_or_else(|| invalid("显示树revision耗尽"))?;
        next.versions.retain(|id, _| next.nodes.contains_key(id));
        for id in &dirty {
            if next.nodes.contains_key(id) {
                next.versions.insert(*id, next.revision);
            }
        }
        let result = Commit {
            revision: next.revision,
            dirty,
        };
        *self = next;
        Ok(result)
    }
    fn validate(
        &self,
        groups: &BTreeSet<String>,
        max_nodes: usize,
    ) -> Result<BTreeMap<NodeId, NodeId>> {
        if self.nodes.len() > max_nodes {
            return Err(invalid(format!("显示树最多{max_nodes}节点")));
        }
        let Some(root) = self.root else {
            if self.nodes.is_empty() {
                return Ok(BTreeMap::new());
            }
            return Err(invalid("显示树缺少根节点"));
        };
        let mut pending = vec![(root, 0)];
        let mut visited = BTreeSet::new();
        let mut parents = BTreeMap::new();
        let mut bytes = 0usize;
        self.checks
            .lock()
            .expect("节点校验缓存锁中毒")
            .retain(|id, _| self.nodes.contains_key(id));
        while let Some((id, depth)) = pending.pop() {
            if depth >= 64 || !visited.insert(id) {
                return Err(invalid("显示树存在循环、共享子节点或深度超过64层"));
            }
            let node = self
                .nodes
                .get(&id)
                .ok_or_else(|| invalid("显示树引用不存在节点"))?;
            if id == 0 || node.id != id {
                return Err(invalid("显示节点ID无效"));
            }
            if node.content.children().len() > max_nodes {
                return Err(invalid(format!("单节点子节点数量超过{max_nodes}")));
            }
            let cached = self
                .checks
                .lock()
                .expect("节点校验缓存锁中毒")
                .get(&id)
                .filter(|check| Arc::ptr_eq(&check.node, node))
                .cloned();
            if let Some(check) = cached {
                for group in &check.groups {
                    check_group(Some(group), groups)?;
                }
                bytes = bytes.saturating_add(check.bytes);
            } else {
                let before = bytes;
                check_group(node.highlight.as_deref(), groups)?;
                if let Some(action) = &node.click {
                    if !valid_name(&action.id) || action.version == 0 {
                        return Err(invalid("节点动作引用无效"));
                    }
                    let size = crate::components::data_tree::size(&action.arguments);
                    if size > 65536 {
                        return Err(invalid("节点动作参数超过64KiB"));
                    }
                    bytes = bytes.saturating_add(size);
                }
                if node.content.children().len() > max_nodes {
                    return Err(invalid(format!("单节点子节点数量超过{max_nodes}")));
                }
                let g = &node.geometry;
                if g.max_width.is_some_and(|max| max < g.min_width)
                    || g.max_height.is_some_and(|max| max < g.min_height)
                    || matches!(g.width, Size::Flex { weight: 0 })
                    || matches!(g.height, Size::Flex { weight: 0 })
                {
                    return Err(invalid("显示节点尺寸约束无效"));
                }
                match &node.content {
                    Content::Text { runs, .. } => {
                        if runs.len() > 65536 {
                            return Err(invalid("文本片段数量超过65536"));
                        }
                        for run in runs {
                            check_group(run.highlight.as_deref(), groups)?;
                            if run.groups.len() > 16 {
                                return Err(invalid("文本片段最多组合16个高亮组"));
                            }
                            for group in &run.groups {
                                check_group(Some(group), groups)?;
                            }
                            bytes = bytes.saturating_add(run.text.len());
                            if run
                                .text
                                .chars()
                                .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
                            {
                                return Err(invalid("显示文本包含终端控制字符"));
                            }
                        }
                    }
                    Content::Box { padding, .. } if *padding > 64 => {
                        return Err(invalid("显示节点内边距超过64单元格"));
                    }
                    _ => {}
                }
                self.checks.lock().expect("节点校验缓存锁中毒").insert(
                    id,
                    Arc::new(NodeCheck {
                        node: node.clone(),
                        bytes: bytes - before,
                        groups: NodeCheck::groups(node),
                    }),
                );
            }
            if bytes > 8 * 1024 * 1024 {
                return Err(invalid("显示树文本超过8MiB"));
            }
            for child in node.content.children() {
                parents.insert(*child, id);
                pending.push((*child, depth + 1));
            }
        }
        if visited.len() != self.nodes.len() {
            return Err(invalid("显示树存在未连接节点"));
        }
        Ok(parents)
    }
}
fn check_group(group: Option<&str>, groups: &BTreeSet<String>) -> Result<()> {
    if let Some(group) = group
        && (!valid_name(group) || !groups.contains(group))
    {
        return Err(invalid(format!("未声明高亮组：{group}")));
    }
    Ok(())
}
fn mark_ancestors(
    mut id: NodeId,
    parents: &BTreeMap<NodeId, NodeId>,
    dirty: &mut BTreeSet<NodeId>,
) {
    while let Some(parent) = parents.get(&id) {
        dirty.insert(*parent);
        id = *parent;
    }
}
