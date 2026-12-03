//! 按窗口约束生成几何快照。主题不参与测量；改变颜色不会使布局缓存失效
use super::{
    Align, Content, Geometry, NodeId, Size, Tree,
    flow::{self, TextRow},
    invalid,
};
use magumu_orchestration::Result;
use ratatui::layout::Rect;
use std::{collections::BTreeMap, sync::Arc};
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
/// 内容尺寸，使用u32以容纳超过屏幕高度的长文档
pub struct Extent {
    /// 终端列数
    pub width: u32,
    /// 终端行数
    pub height: u32,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
/// 单个Scroll节点的窗口局部滚动偏移，不写入共享Tree
pub struct Offset {
    /// 水平单元格偏移
    pub x: u32,
    /// 垂直行偏移
    pub y: u32,
}
/// 内容坐标可超出屏幕，甚至因滚动为负；只在可见区域转换成终端u16坐标
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    /// 内容左边界的有符号列坐标
    pub x: i64,
    /// 内容上边界的有符号行坐标
    pub y: i64,
    /// 未剪裁宽度
    pub width: u32,
    /// 未剪裁高度
    pub height: u32,
}
impl Region {
    /// 与终端剪裁区求交后安全转为u16矩形；无交集返回空矩形
    pub fn clipped(self, clip: Rect) -> Rect {
        let x = self.x.max(i64::from(clip.x));
        let y = self.y.max(i64::from(clip.y));
        let right =
            (self.x + i64::from(self.width)).min(i64::from(clip.right()));
        let bottom =
            (self.y + i64::from(self.height)).min(i64::from(clip.bottom()));
        if right <= x || bottom <= y {
            return Rect::default();
        }
        Rect::new(x as u16, y as u16, (right - x) as u16, (bottom - y) as u16)
    }
    fn inner(self, padding: u32) -> Self {
        Self {
            x: self.x + i64::from(padding),
            y: self.y + i64::from(padding),
            width: self.width.saturating_sub(padding.saturating_mul(2)),
            height: self.height.saturating_sub(padding.saturating_mul(2)),
        }
    }
}
#[derive(Clone, Debug)]
/// 节点的内容几何及独立剪裁区；溢出父级不等于不可见
pub struct Placement {
    /// 原场景节点身份
    pub node: NodeId,
    /// 滚动后的有符号内容区域
    pub region: Region,
    /// 继承并与Scroll相交的终端剪裁区域
    pub clip: Rect,
    /// 布局父节点，用于嵌套滚动回溯
    pub parent: Option<NodeId>,
}
#[derive(Clone, Debug)]
/// 绑定场景身份和revision的只读布局；不能用于另一棵同版本场景树
pub struct Layout {
    pub(crate) scene: Arc<()>,
    /// 排版时的树版本
    pub revision: u64,
    /// 终端可用区域
    pub area: Rect,
    /// 按绘制顺序排列的节点几何
    pub placements: Vec<Placement>,
    /// 各Scroll节点的最大有效偏移，单位为列/行
    pub scroll_bounds: BTreeMap<NodeId, Extent>,
    pub(crate) text: BTreeMap<NodeId, Arc<Vec<TextRow>>>,
}
impl Layout {
    /// 从最后绘制节点逆序命中终端列x/行y；按每个节点实际clip判断
    pub fn hit(&self, x: u16, y: u16) -> Option<NodeId> {
        self.placements
            .iter()
            .rev()
            .find(|p| p.region.clipped(p.clip).contains((x, y).into()))
            .map(|p| p.node)
    }
}
#[derive(Clone)]
struct Measure {
    version: u64,
    available: Extent,
    size: Extent,
}
#[derive(Clone)]
struct Flow {
    version: u64,
    width: u16,
    rows: Arc<Vec<TextRow>>,
}
struct PlacementJob<'a> {
    tree: &'a Tree,
    offsets: &'a BTreeMap<NodeId, Offset>,
    layout: &'a mut Layout,
}
/// 每个Window保留自己的实例；内容Tree共享，但宽度、滚动和几何缓存绝不共享
#[derive(Default, Clone)]
pub struct Engine {
    scene: Option<Arc<()>>,
    row_count: usize,
    measure: BTreeMap<NodeId, Measure>,
    flows: BTreeMap<NodeId, Flow>,
}
impl Engine {
    /// Document适配器的扁平文本列；稳定前缀直接复用Placement/文本流，避免每次流式追加
    /// 都让通用Flex分配器反复测量数万条历史行。布局仍是同一Tree/Layout/paint协议
    pub(crate) fn document(
        &mut self,
        tree: &Tree,
        width: u16,
        previous: Option<&Layout>,
        common: usize,
    ) -> Result<Layout> {
        super::statistics::layout();
        let root = tree.root().ok_or_else(|| invalid("Document缺少根节点"))?;
        let Content::Column { children, gap: 0 } =
            &tree.node(root).unwrap().content
        else {
            return Err(invalid("Document适配根必须为无间隙文本列"));
        };
        self.flows.retain(|id, _| tree.node(*id).is_some());
        self.row_count = self.flows.values().map(|flow| flow.rows.len()).sum();
        let area = Rect::new(0, 0, width, 1);
        let mut layout = Layout {
            scene: tree.identity.clone(),
            revision: tree.revision(),
            area,
            placements: vec![Placement {
                node: root,
                parent: None,
                clip: area,
                region: Region {
                    x: 0,
                    y: 0,
                    width: width.into(),
                    height: 0,
                },
            }],
            scroll_bounds: BTreeMap::new(),
            text: BTreeMap::new(),
        };
        let mut y = 0;
        for (index, id) in children.iter().enumerate() {
            let node = tree.node(*id).unwrap();
            if index < common
                && let Some(previous) = previous
            {
                let placement = previous.placements[index + 1].clone();
                y += placement.region.height;
                layout.placements.push(placement);
                layout.text.insert(*id, previous.text[id].clone());
                continue;
            }
            let natural = flow::natural_width(node).max(1).min(width.into());
            let rows = self.flow(tree, *id, natural)?;
            let height = rows.len() as u32;
            layout.placements.push(Placement {
                node: *id,
                parent: Some(root),
                clip: area,
                region: Region {
                    x: align(&node.geometry, width.into(), natural).into(),
                    y: y.into(),
                    width: natural,
                    height,
                },
            });
            layout.text.insert(*id, rows);
            y += height;
        }
        layout.placements[0].region.height = y;
        Ok(layout)
    }
    /// 按area与窗口局部offsets生成布局，树版本和约束相同则复用测量
    ///
    /// 更换场景身份清空旧缓存；总排版超过131072行或引用无效时返回业务错误
    pub fn layout(
        &mut self,
        tree: &Tree,
        area: Rect,
        offsets: &BTreeMap<NodeId, Offset>,
    ) -> Result<Layout> {
        super::statistics::layout();
        if self
            .scene
            .as_ref()
            .is_none_or(|scene| !Arc::ptr_eq(scene, &tree.identity))
        {
            self.measure.clear();
            self.flows.clear();
            self.row_count = 0;
            self.scene = Some(tree.identity.clone());
        }
        self.measure.retain(|id, _| tree.node(*id).is_some());
        self.flows.retain(|id, _| tree.node(*id).is_some());
        self.row_count = self.flows.values().map(|flow| flow.rows.len()).sum();
        let mut layout = Layout {
            scene: tree.identity.clone(),
            revision: tree.revision(),
            area,
            placements: Vec::new(),
            scroll_bounds: BTreeMap::new(),
            text: BTreeMap::new(),
        };
        if let Some(root) = tree.root() {
            let size = self.measure(
                tree,
                root,
                Extent {
                    width: u32::from(area.width),
                    height: u32::from(area.height),
                },
            )?;
            self.place(
                root,
                Region {
                    x: i64::from(area.x),
                    y: i64::from(area.y),
                    width: size.width,
                    height: size.height,
                },
                area,
                None,
                &mut PlacementJob {
                    tree,
                    offsets,
                    layout: &mut layout,
                },
            )?;
        }
        Ok(layout)
    }
    fn flow(
        &mut self,
        tree: &Tree,
        id: NodeId,
        width: u32,
    ) -> Result<Arc<Vec<TextRow>>> {
        let version = tree.layout_version(id).unwrap_or(0);
        let width = width.min(u32::from(u16::MAX)) as u16;
        if let Some(flow) = self.flows.get(&id)
            && flow.version == version
            && flow.width == width
        {
            return Ok(flow.rows.clone());
        }
        let rows = Arc::new(flow::rows(tree.node(id).unwrap(), width)?);
        let count = self
            .row_count
            .saturating_sub(
                self.flows.get(&id).map_or(0, |flow| flow.rows.len()),
            )
            .saturating_add(rows.len());
        if count > 131_072 {
            return Err(invalid("显示树排版总行数超过131072"));
        }
        self.row_count = count;
        self.flows.insert(
            id,
            Flow {
                version,
                width,
                rows: rows.clone(),
            },
        );
        Ok(rows)
    }
    fn measure(
        &mut self,
        tree: &Tree,
        id: NodeId,
        mut available: Extent,
    ) -> Result<Extent> {
        let version = tree.layout_version(id).unwrap_or(0);
        let node = tree.node(id).ok_or_else(|| invalid("布局节点不存在"))?;
        // 非Flex文本的高度只依赖折行宽度，不依赖父级分配给它的高度。
        // 容器/Scroll仍使用完整约束，不能把嵌套视口当成普通文本。
        if matches!(node.content, Content::Text { .. })
            && !matches!(node.geometry.height, Size::Flex { .. })
        {
            available.height = 0;
        }
        if let Some(cached) = self.measure.get(&id)
            && cached.version == version
            && cached.available == available
        {
            return Ok(cached.size);
        }
        let width = match node.geometry.width {
            Size::Auto => {
                if matches!(node.content, Content::Text { .. }) {
                    flow::natural_width(node).max(1).min(available.width)
                } else {
                    available.width
                }
            }
            Size::Cells { value } => u32::from(value),
            Size::Flex { .. } => available.width,
        };
        let width =
            constrain(width, node.geometry.min_width, node.geometry.max_width);
        let inside = Extent {
            width,
            height: available.height,
        };
        let natural = match &node.content {
            Content::Text { .. } => self.flow(tree, id, width)?.len() as u32,
            Content::Column { children, gap } => {
                let sizes =
                    self.allocations(tree, children, inside, false, *gap)?;
                let mut total = gaps(children.len(), *gap);
                for (child, height) in children.iter().zip(sizes) {
                    let size =
                        self.measure(tree, *child, Extent { width, height })?;
                    total = total.saturating_add(size.height);
                }
                total
            }
            Content::Row { children, gap } => {
                let sizes =
                    self.allocations(tree, children, inside, true, *gap)?;
                let mut maximum = 0;
                for (child, width) in children.iter().zip(sizes) {
                    maximum = maximum.max(
                        self.measure(
                            tree,
                            *child,
                            Extent {
                                width,
                                height: available.height,
                            },
                        )?
                        .height,
                    );
                }
                maximum
            }
            Content::Box {
                child,
                padding,
                border,
            } => {
                let padding = u32::from(*padding) + u32::from(*border);
                self.measure(
                    tree,
                    *child,
                    Extent {
                        width: width.saturating_sub(2 * padding),
                        height: available.height.saturating_sub(2 * padding),
                    },
                )?
                .height
                .saturating_add(2 * padding)
            }
            Content::Scroll { .. } => available.height,
        };
        let height = match node.geometry.height {
            Size::Auto => natural,
            Size::Cells { value } => u32::from(value),
            Size::Flex { .. } => available.height,
        };
        let size = Extent {
            width,
            height: constrain(
                height,
                node.geometry.min_height,
                node.geometry.max_height,
            ),
        };
        self.measure.insert(
            id,
            Measure {
                version,
                available,
                size,
            },
        );
        Ok(size)
    }
    fn allocations(
        &mut self,
        tree: &Tree,
        children: &[NodeId],
        available: Extent,
        horizontal: bool,
        gap: u16,
    ) -> Result<Vec<u32>> {
        let mut sizes = vec![0; children.len()];
        let mut fixed = gaps(children.len(), gap);
        let mut weights = 0u64;
        for (index, id) in children.iter().enumerate() {
            let node = tree.node(*id).unwrap();
            let basis = if horizontal {
                &node.geometry.width
            } else {
                &node.geometry.height
            };
            if let Size::Flex { weight } = basis {
                weights += u64::from(*weight);
                continue;
            }
            let measured = self.measure(tree, *id, available)?;
            sizes[index] = if horizontal {
                measured.width
            } else {
                measured.height
            };
            fixed = fixed.saturating_add(sizes[index]);
        }
        let remaining = if horizontal {
            available.width
        } else {
            available.height
        }
        .saturating_sub(fixed);
        let mut used = 0u64;
        for (index, id) in children.iter().enumerate() {
            let node = tree.node(*id).unwrap();
            let basis = if horizontal {
                &node.geometry.width
            } else {
                &node.geometry.height
            };
            if let Size::Flex { weight } = basis {
                let before = used;
                used += u64::from(*weight);
                sizes[index] = ((used * u64::from(remaining) / weights)
                    - (before * u64::from(remaining) / weights))
                    as u32;
            }
        }
        Ok(sizes)
    }
    fn place(
        &mut self,
        id: NodeId,
        region: Region,
        clip: Rect,
        parent: Option<NodeId>,
        job: &mut PlacementJob<'_>,
    ) -> Result<()> {
        let tree = job.tree;
        let node = tree.node(id).unwrap();
        let visible = region.clipped(clip);
        job.layout.placements.push(Placement {
            node: id,
            region,
            clip,
            parent,
        });
        match &node.content {
            Content::Text { .. } => {
                job.layout
                    .text
                    .insert(id, self.flow(tree, id, region.width)?);
            }
            Content::Row { children, gap }
            | Content::Column { children, gap } => {
                let horizontal = matches!(node.content, Content::Row { .. });
                let available = Extent {
                    width: region.width,
                    height: region.height,
                };
                let sizes = self
                    .allocations(tree, children, available, horizontal, *gap)?;
                let mut cursor = 0i64;
                for (child, main) in children.iter().zip(sizes) {
                    let room = if horizontal {
                        Extent {
                            width: main,
                            height: region.height,
                        }
                    } else {
                        Extent {
                            width: region.width,
                            height: main,
                        }
                    };
                    let measured = self.measure(tree, *child, room)?;
                    let geometry = &tree.node(*child).unwrap().geometry;
                    let mut size = measured;
                    if geometry.align == Align::Stretch {
                        if horizontal {
                            size.height = region.height;
                        } else {
                            size.width = region.width;
                        }
                    }
                    let cross = if horizontal {
                        align(geometry, region.height, size.height)
                    } else {
                        align(geometry, region.width, size.width)
                    };
                    let child_region = Region {
                        x: region.x
                            + if horizontal {
                                cursor
                            } else {
                                i64::from(cross)
                            },
                        y: region.y
                            + if horizontal {
                                i64::from(cross)
                            } else {
                                cursor
                            },
                        width: size.width,
                        height: size.height,
                    };
                    self.place(*child, child_region, visible, Some(id), job)?;
                    cursor += i64::from(if horizontal {
                        size.width
                    } else {
                        size.height
                    }) + i64::from(*gap);
                }
            }
            Content::Box {
                child,
                padding,
                border,
            } => {
                let inner =
                    region.inner(u32::from(*padding) + u32::from(*border));
                let size = self.measure(
                    tree,
                    *child,
                    Extent {
                        width: inner.width,
                        height: inner.height,
                    },
                )?;
                let g = &tree.node(*child).unwrap().geometry;
                let width = if g.align == Align::Stretch {
                    inner.width
                } else {
                    size.width
                };
                self.place(
                    *child,
                    Region {
                        x: inner.x + i64::from(align(g, inner.width, width)),
                        y: inner.y,
                        width,
                        height: size.height,
                    },
                    inner.clipped(visible),
                    Some(id),
                    job,
                )?;
            }
            Content::Scroll { child } => {
                let size = self.measure(
                    tree,
                    *child,
                    Extent {
                        width: region.width,
                        height: region.height,
                    },
                )?;
                let bounds = Extent {
                    width: size.width.saturating_sub(region.width),
                    height: size.height.saturating_sub(region.height),
                };
                job.layout.scroll_bounds.insert(id, bounds);
                let offset = job.offsets.get(&id).copied().unwrap_or_default();
                self.place(
                    *child,
                    Region {
                        x: region.x - i64::from(offset.x.min(bounds.width)),
                        y: region.y - i64::from(offset.y.min(bounds.height)),
                        width: size.width,
                        height: size.height,
                    },
                    visible,
                    Some(id),
                    job,
                )?;
            }
        }
        Ok(())
    }
}
fn constrain(value: u32, min: u16, max: Option<u16>) -> u32 {
    value
        .max(u32::from(min))
        .min(max.map_or(u32::MAX, u32::from))
}
fn gaps(count: usize, gap: u16) -> u32 {
    (count.saturating_sub(1) as u32).saturating_mul(u32::from(gap))
}
fn align(geometry: &Geometry, available: u32, size: u32) -> u32 {
    match geometry.align {
        Align::Center => available.saturating_sub(size) / 2,
        Align::End => available.saturating_sub(size),
        _ => 0,
    }
}
