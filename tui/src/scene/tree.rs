//! 场景树和批次提交权威；节点只携带数据，布局、主题和交互权限另行处理
//!
//! 克隆保留场景身份并共享不可变节点。局部校验缓存可共享，但每次提交仍复核
//! 当前高亮声明与整图结构；失败候选不推进可见revision或复用已退役节点身份
use super::{invalid, valid_name};
use magumu_orchestration::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
/// 场景内非零、单调分配的节点身份；Clear也不重置高水位
pub type NodeId = u64;
/// 尺寸以终端单元格计；Auto由内容测量，Flex参与父容器剩余空间分配
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.scene.size", version = 2)]
pub enum Size {
    /// 按内容及可用空间测量
    #[default]
    Auto,
    /// 固定终端单元格数
    Cells {
        /// 列数或行数
        value: u16,
    },
    /// 按非零权重分配父容器剩余空间
    Flex {
        /// 相对权重，零在提交时拒绝
        weight: u16,
    },
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.scene.align", version = 2)]
/// 节点在可分配空间内的对齐策略
pub enum Align {
    /// 起点对齐
    #[default]
    Start,
    /// 居中
    Center,
    /// 终点对齐
    End,
    /// 占用可分配空间
    Stretch,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.scene.geometry", version = 2)]
/// 不含主题的单元格尺寸约束；最小尺寸不得超过显式最大尺寸
pub struct Geometry {
    /// 横向尺寸策略
    #[serde(default)]
    pub width: Size,
    /// 纵向尺寸策略
    #[serde(default)]
    pub height: Size,
    /// 最小列数
    #[serde(default)]
    pub min_width: u16,
    /// 最小行数
    #[serde(default)]
    pub min_height: u16,
    /// 最大列数；None不施加此上限
    #[serde(default)]
    pub max_width: Option<u16>,
    /// 最大行数；None不施加此上限
    #[serde(default)]
    pub max_height: Option<u16>,
    /// 内容对齐，不改变源字符串
    #[serde(default)]
    pub align: Align,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.scene.run", version = 2)]
/// 同一语义样式的原文片段；字素测量可跨片段边界拼接
pub struct Run {
    /// 原始UTF-8文本，提交时拒绝非换行/制表终端控制字符
    pub text: String,
    /// 首先应用的单一语义组
    #[serde(default)]
    pub highlight: Option<String>,
    /// 按顺序覆盖的附加语义组，最多16项
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.scene.overflow", version = 2)]
/// 文本超出排版宽度时的处理，不修改源文本
pub enum Overflow {
    /// 按字素硬折行
    #[default]
    Wrap,
    /// 优先按词边界折行
    WordWrap,
    /// 截去可见区域之外的单元格
    Clip,
    /// 末尾以省略号指示截断
    Ellipsis,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.scene.content", version = 2)]
/// 节点内容及子节点引用；一棵已提交树中每个子节点只能有一个父节点
pub enum Content {
    /// 文本叶，片段间连续测量
    Text {
        /// 按源码顺序排列的片段
        runs: Vec<Run>,
        /// 宽度不足时的显示策略
        #[serde(default)]
        overflow: Overflow,
    },
    /// 水平排列的子节点
    Row {
        /// 从左到右的节点身份
        children: Vec<NodeId>,
        /// 相邻子节点间的空列数
        #[serde(default)]
        gap: u16,
    },
    /// 垂直排列的子节点
    Column {
        /// 从上到下的节点身份
        children: Vec<NodeId>,
        /// 相邻子节点间的空行数
        #[serde(default)]
        gap: u16,
    },
    /// 单子节点的边框和内边距容器
    Box {
        /// 唯一子节点身份
        child: NodeId,
        /// 四边内边距，最多64单元格
        #[serde(default)]
        padding: u16,
        /// 是否绘制边框
        #[serde(default)]
        border: bool,
    },
    /// 这里只描述可滚动区域；offset/follow属于每个Window，不能写进共享树
    Scroll {
        /// 被窗口局部offset裁剪的子节点
        child: NodeId,
    },
}
impl Content {
    /// 借用直接子节点身份；文本返回空切片，不递归遍历
    pub fn children(&self) -> &[NodeId] {
        match self {
            Self::Text { .. } => &[],
            Self::Row { children, .. } | Self::Column { children, .. } => {
                children
            }
            Self::Box { child, .. } | Self::Scroll { child } => {
                std::slice::from_ref(child)
            }
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.scene.node", version = 2)]
/// 不可变场景节点；更新通过Tree::apply批量验证后发布
pub struct Node {
    /// 场景内稳定身份
    pub id: NodeId,
    /// 点击时引用的动作数据，不授予执行能力
    #[serde(default)]
    pub click: Option<Action>,
    /// 本节点继承给后代的语义组
    #[serde(default)]
    pub highlight: Option<String>,
    /// 尺寸和对齐约束
    #[serde(default)]
    pub geometry: Geometry,
    /// 文本或容器载荷
    pub content: Content,
}
/// 节点只声明语义动作，不携带回调或宿主控制能力；权限在Surface提交和实际点击时复核
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Action {
    /// 原内容owner注册的动作名称
    pub id: String,
    /// 动作公开版本，必须非零
    pub version: u32,
    /// 无能力JSON数据，提交和派发时校验Schema，最多64KiB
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
    fn shape(
        types: &mut BTreeMap<String, composition_compat::Shape>,
    ) -> composition_compat::Shape {
        ActionData::shape(types)
    }
    fn into_value(
        self,
    ) -> composition_compat::Result<composition_compat::Value> {
        ActionData {
            id: self.id,
            version: self.version,
            arguments: crate::components::data_tree::DataTree(self.arguments),
        }
        .into_value()
    }
    fn from_value(
        value: composition_compat::Value,
    ) -> composition_compat::Result<Self> {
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
/// 候选树内按顺序应用的编辑；只有整批验证成功才对外可见
pub enum Edit {
    /// 插入新节点或替换当前节点的完整载荷
    Put {
        /// 完整候选节点
        node: Node,
    },
    /// 删除节点；引用关系必须在同批内修复
    Remove {
        /// 要删除的现存节点
        id: NodeId,
    },
    /// 更换根节点
    Root {
        /// 候选图中的新根身份
        id: NodeId,
    },
    /// 清空内容但保留场景身份和节点高水位
    Clear,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.scene.batch", version = 2)]
/// 乐观并发批次；revision必须等于当前树版本
pub struct Batch {
    /// 调用者观察到的提交前版本
    pub revision: u64,
    /// 顺序编辑，公开Surface最多8192项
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
                n.saturating_add(crate::components::data_tree::string_size(
                    &run.text,
                ))
                .saturating_add(run.highlight.as_ref().map_or(0, String::len))
                .saturating_add(
                    run.groups
                        .iter()
                        .map(|group| {
                            crate::components::data_tree::string_size(group)
                        })
                        .sum::<usize>(),
                )
                .saturating_add(64)
            }),
            Content::Row { children, .. }
            | Content::Column { children, .. } => {
                children.len().saturating_mul(24)
            }
            _ => 64,
        };
        let action =
            self.click.as_ref().map_or(0, |action| {
                action.id.len().saturating_add(
                    crate::components::data_tree::size(&action.arguments),
                )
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
        let mut groups =
            node.highlight.iter().cloned().collect::<BTreeSet<_>>();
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
/// 一次成功批次的版本和布局失效范围
pub struct Commit {
    /// 新版本，即原版本加一
    pub revision: u64,
    /// 直接修改节点及旧/新路径上的祖先，包含已删除身份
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
                lines.push(
                    runs.iter()
                        .map(|run| run.text.as_str())
                        .collect::<String>(),
                );
            }
            pending.extend(node.content.children().iter().rev().copied());
        }
        lines.join("\n")
    }
    /// 当前成功提交次数；失败批次保持原值
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// 节点最近布局失效版本；不存在返回None，未改变子树可复用旧测量
    pub fn layout_version(&self, id: NodeId) -> Option<u64> {
        self.versions.get(&id).copied()
    }
    /// 根身份；空树返回None
    pub fn root(&self) -> Option<NodeId> {
        self.root
    }
    /// 借用不可变节点；Arc身份用于局部校验缓存，不代表当前权限仍有效
    pub fn node(&self, id: NodeId) -> Option<&Arc<Node>> {
        self.nodes.get(&id)
    }
    /// 按身份顺序遍历全部节点，不是绘制顺序
    pub fn nodes(&self) -> impl Iterator<Item = &Arc<Node>> {
        self.nodes.values()
    }
    /// 返回直接父身份；根或不存在节点返回None
    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.parents.get(&id).copied()
    }
    /// 当前保留节点数，不含已退役身份
    pub fn len(&self) -> usize {
        self.nodes.len()
    }
    /// 当前是否没有节点
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
    /// 在候选快照上校验整批操作；失败既不改节点，也不推进revision
    ///
    /// groups是本次有效声明集合。版本、身份、图结构、样式引用或8MiB载荷预算
    /// 不合法时返回InvalidOutput；最多4096节点、64层，不执行异步工作
    pub fn apply(
        &mut self,
        batch: Batch,
        groups: &BTreeSet<String>,
    ) -> Result<Commit> {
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
                    if !self.nodes.contains_key(&node.id)
                        && node.id <= previous_high_water
                    {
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
                Edit::Clear => {
                    return Err(invalid("Document适配器不能清空场景身份"));
                }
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
                    if !self.nodes.contains_key(&node.id)
                        && node.id <= self.high_water
                    {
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
                return Err(invalid(
                    "显示树存在循环、共享子节点或深度超过64层",
                ));
            }
            let node = self
                .nodes
                .get(&id)
                .ok_or_else(|| invalid("显示树引用不存在节点"))?;
            if id == 0 || node.id != id {
                return Err(invalid("显示节点ID无效"));
            }
            if node.content.children().len() > max_nodes {
                return Err(invalid(format!(
                    "单节点子节点数量超过{max_nodes}"
                )));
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
                    let size =
                        crate::components::data_tree::size(&action.arguments);
                    if size > 65536 {
                        return Err(invalid("节点动作参数超过64KiB"));
                    }
                    bytes = bytes.saturating_add(size);
                }
                if node.content.children().len() > max_nodes {
                    return Err(invalid(format!(
                        "单节点子节点数量超过{max_nodes}"
                    )));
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
                                return Err(invalid(
                                    "文本片段最多组合16个高亮组",
                                ));
                            }
                            for group in &run.groups {
                                check_group(Some(group), groups)?;
                            }
                            bytes = bytes.saturating_add(run.text.len());
                            if run.text.chars().any(|c| {
                                c.is_control() && !matches!(c, '\n' | '\t')
                            }) {
                                return Err(invalid(
                                    "显示文本包含终端控制字符",
                                ));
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
