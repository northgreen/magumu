//! 复用Figurehead的严格解析及分层布局，独立绘制紧凑显示列网格
//! 判断框采用完整多行方框与菱形角，参考beautiful-mermaid的视觉约定
//! 不复制其实现；特殊形状和特殊边仍走原后端完整路径
use super::cells::Canvas;
use super::flowchart_layout::{
    horizontal_entry, separate_subgraph_titles, source_connection,
};
use figurehead::core::{
    Database, Direction, EdgeType, LayoutAlgorithm, NodeShape, Parser,
    wrap_label,
};
use figurehead::plugins::flowchart::{
    FlowchartDatabase, FlowchartLayoutAlgorithm, FlowchartParser, LayoutConfig,
    PositionedEdge,
};
use unicode_width::UnicodeWidthStr;
type Point = (usize, usize);

/// 非目标图返回None；语法、坐标或网格失败返回显式错误
pub(super) fn render(source: &str) -> Option<Result<String, super::Failure>> {
    if !matches!(
        source.split_whitespace().next(),
        Some("flowchart" | "graph")
    ) {
        return None;
    }
    let mut db = FlowchartDatabase::new();
    if FlowchartParser::new().parse(source, &mut db).is_err() {
        return Some(Err(super::Failure::InvalidSource));
    }
    if db.nodes().any(|n| {
        !matches!(
            n.shape,
            NodeShape::Rectangle | NodeShape::RoundedRect | NodeShape::Diamond
        )
    }) || db
        .edges()
        .any(|e| !matches!(e.edge_type, EdgeType::Arrow | EdgeType::Line))
    {
        return None;
    }
    Some(paint(&db).map_err(|_| super::Failure::GridBudget))
}

fn paint(db: &FlowchartDatabase) -> Result<String, ()> {
    let config = LayoutConfig {
        rank_sep: if matches!(
            db.direction(),
            Direction::LeftRight | Direction::RightLeft
        ) {
            6
        } else {
            3
        },
        node_sep: 3,
        ..LayoutConfig::default()
    };
    let mut layout = FlowchartLayoutAlgorithm::with_config(config)
        .layout(db)
        .map_err(|_| ())?;
    separate_subgraph_titles(&mut layout);
    // 上游的总尺寸不总包含循环边通道，分配前纳入所有路由坐标
    for edge in &layout.edges {
        for &(x, y) in &edge.waypoints {
            layout.width = layout.width.max(x + 2);
            layout.height = layout.height.max(y + 2);
        }
    }
    // 上游的节点布局不为边标签保留外侧空间；只扩充所需的有界空白，
    // 最终仍按请求预算检查完整网格，不裁掉长标签。
    let labels: Vec<_> =
        db.edges().filter_map(|e| e.label.as_deref()).collect();
    let label_width = labels
        .iter()
        .flat_map(|s| s.lines())
        .map(UnicodeWidthStr::width)
        .max()
        .unwrap_or(0);
    let label_height =
        labels.iter().map(|s| s.lines().count()).max().unwrap_or(0);
    if !labels.is_empty() {
        let last_x = layout
            .edges
            .iter()
            .flat_map(|e| &e.waypoints)
            .map(|p| p.0)
            .max()
            .unwrap_or(0);
        layout.width = layout.width.max(last_x + label_width + 2);
        layout.height += label_height.saturating_sub(1);
    }
    // 分配前检查，避免先建立超预算画布再回退
    if layout.width > 512
        || layout.height > 512
        || layout.width * layout.height > 65_536
    {
        return Err(());
    }
    let mut canvas = Canvas::new(layout.width, layout.height);
    let mut subgraphs: Vec<_> = layout.subgraphs.iter().collect();
    subgraphs.sort_by_key(|s| s.depth);
    for s in subgraphs {
        frame(
            &mut canvas,
            s.x,
            s.y,
            s.width,
            s.height,
            ["╔", "╗", "╚", "╝"],
        )?;
        let title = format!(" {} ", s.title);
        if title.width() + 2 > s.width {
            return Err(());
        }
        canvas.text(s.x + 1, s.y, &title)?;
    }
    let mut edge_occurrences = std::collections::HashMap::new();
    let mut routes = Vec::new();
    for edge in &layout.edges {
        // Database迭代顺序不等于布局顺序；同端点平行边按出现次数绑定
        let occurrence = edge_occurrences
            .entry((&edge.from_id, &edge.to_id))
            .or_insert(0);
        let data = db
            .edges()
            .filter(|e| {
                endpoint_matches(db, &edge.from_id, &e.from)
                    && endpoint_matches(db, &edge.to_id, &e.to)
            })
            .nth(*occurrence)
            .ok_or(())?;
        *occurrence += 1;
        let mut adjusted = edge.clone();
        adjust_endpoints(&mut adjusted, &layout);
        let mut points =
            route(&adjusted, horizontal_entry(&adjusted, &layout)?);
        if ensure_clear(&points, &layout, db).is_err() {
            points = super::detour::route(&points, &layout, db)?;
        }
        stroke(&mut canvas, &points)?;
        source_connection(&mut canvas, &adjusted, &layout)?;
        routes.push((data, points));
    }
    // 线先于箭头与标签，保证合流不会擦掉箭头
    for (edge, points) in &routes {
        if edge.edge_type == EdgeType::Arrow {
            arrow(&mut canvas, points)?;
        }
    }
    for n in &layout.nodes {
        // 带独立direction的子图在布局中以合成节点占位，不重复画成普通框
        let Some(data) = db.get_node(&n.id) else {
            continue;
        };
        let corners = match data.shape {
            NodeShape::Diamond => ["◇", "◇", "◇", "◇"],
            NodeShape::RoundedRect => ["╭", "╮", "╰", "╯"],
            _ => ["┌", "┐", "└", "┘"],
        };
        frame(&mut canvas, n.x, n.y, n.width, n.height, corners)?;
        let lines: Vec<_> = data
            .label
            .split('\n')
            .flat_map(|line| wrap_label(line, 30))
            .collect();
        for (row, line) in lines.iter().enumerate() {
            if line.width() + 2 > n.width || row + 2 >= n.height {
                return Err(());
            }
            canvas.text(
                n.x + (n.width - line.width()) / 2,
                n.y + 1 + row,
                line,
            )?;
        }
    }
    for (edge, points) in &routes {
        if let Some(label) = &edge.label {
            edge_label(&mut canvas, points, label)?;
        }
    }
    Ok(canvas.finish())
}

/// 框内部先清空，连线不能穿过标签；四边始终完整
fn frame(
    c: &mut Canvas,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    corners: [&str; 4],
) -> Result<(), ()> {
    for row in 0..h {
        c.text(x, y + row, &" ".repeat(w))?;
        if row == 0 || row == h - 1 {
            let start = if row == 0 { 0 } else { 2 };
            c.text(x, y + row, corners[start])?;
            c.text(x + 1, y + row, &"─".repeat(w - 2))?;
            c.text(x + w - 1, y + row, corners[start + 1])?;
        } else {
            c.text(x, y + row, "│")?;
            c.text(x + w - 1, y + row, "│")?;
        }
    }
    Ok(())
}

/// 由实际边界决定端点退让，循环边不一定沿图的全局方向进入节点
fn adjust_endpoints(
    edge: &mut PositionedEdge,
    layout: &figurehead::plugins::flowchart::FlowchartLayoutResult,
) {
    let last = edge.waypoints.len().saturating_sub(1);
    for (index, id) in [(0, &edge.from_id), (last, &edge.to_id)] {
        let rect = layout
            .nodes
            .iter()
            .find(|n| &n.id == id)
            .map(|n| (n.x, n.y, n.width, n.height))
            .or_else(|| {
                layout
                    .subgraphs
                    .iter()
                    .find(|s| &s.id == id)
                    .map(|s| (s.x, s.y, s.width, s.height))
            });
        let Some((x, y, w, h)) = rect else {
            continue;
        };
        let Some(p) = edge.waypoints.get_mut(index) else {
            continue;
        };
        if p.0 == x && p.1 >= y && p.1 < y + h {
            p.0 = x.saturating_sub(1);
        } else if p.0 == x + w - 1 && p.1 >= y && p.1 < y + h {
            p.0 += 1;
        } else if p.1 == y && p.0 >= x && p.0 < x + w {
            p.1 = y.saturating_sub(1);
        } else if p.1 == y + h - 1 && p.0 >= x && p.0 < x + w {
            p.1 += 1;
        }
    }
}

/// 以布局的分叉/合流坐标生成正交线段
fn route(edge: &PositionedEdge, horizontal: bool) -> Vec<Point> {
    let mut raw = edge.waypoints.clone();
    if raw.len() < 2 {
        return raw;
    }
    if raw.len() == 2 {
        let from = raw[0];
        let to = raw[1];
        if let (Some(j), Some(m)) = (edge.junction, edge.merge_junction) {
            raw = if horizontal {
                vec![
                    from,
                    (j.0, from.1),
                    (j.0, m.1),
                    (m.0, m.1),
                    (m.0, to.1),
                    to,
                ]
            } else {
                vec![
                    from,
                    (from.0, j.1),
                    (m.0, j.1),
                    (m.0, m.1),
                    (to.0, m.1),
                    to,
                ]
            };
        } else if let Some(j) = edge.junction.or(edge.merge_junction) {
            raw = if horizontal {
                vec![from, (j.0, from.1), (j.0, to.1), to]
            } else {
                vec![from, (from.0, j.1), (to.0, j.1), to]
            };
        } else if from.0 != to.0 && from.1 != to.1 {
            raw = if horizontal {
                let x = (from.0 + to.0) / 2;
                vec![from, (x, from.1), (x, to.1), to]
            } else {
                let y = (from.1 + to.1) / 2;
                vec![from, (from.0, y), (to.0, y), to]
            };
        }
    }
    raw.dedup();
    raw
}

/// 不允许绘制后靠节点覆盖掩盖穿框路由；无法放下的完整图回退源码
fn ensure_clear(
    points: &[Point],
    layout: &figurehead::plugins::flowchart::FlowchartLayoutResult,
    db: &FlowchartDatabase,
) -> Result<(), ()> {
    for pair in points.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if layout
            .nodes
            .iter()
            .filter(|n| db.get_node(&n.id).is_some())
            .any(|n| {
                a.0.min(b.0) < n.x + n.width
                    && a.0.max(b.0) >= n.x
                    && a.1.min(b.1) < n.y + n.height
                    && a.1.max(b.1) >= n.y
            })
        {
            return Err(());
        }
        for s in &layout.subgraphs {
            if a.0.min(b.0) < s.x + s.width
                && a.0.max(b.0) >= s.x
                && a.1.min(b.1) <= s.y
                && a.1.max(b.1) >= s.y
            {
                return Err(());
            }
        }
    }
    Ok(())
}

/// 独立方向的子图折叠后，跨边端点绑定到子图而非原始成员
fn endpoint_matches(
    db: &FlowchartDatabase,
    positioned: &str,
    original: &str,
) -> bool {
    positioned == original
        || db.get_subgraph(positioned).is_some()
            && db
                .subgraph_all_members(positioned)
                .iter()
                .any(|id| id == original)
}

fn stroke(c: &mut Canvas, points: &[Point]) -> Result<(), ()> {
    for pair in points.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if a.0 != b.0 && a.1 != b.1 {
            return Err(());
        }
        let length = a.0.abs_diff(b.0) + a.1.abs_diff(b.1);
        if length == 0 {
            continue;
        }
        for i in 0..=length {
            let x = if a.0 < b.0 {
                a.0 + i
            } else if a.0 > b.0 {
                a.0 - i
            } else {
                a.0
            };
            let y = if a.1 < b.1 {
                a.1 + i
            } else if a.1 > b.1 {
                a.1 - i
            } else {
                a.1
            };
            let forward = if a.0 < b.0 {
                8
            } else if a.0 > b.0 {
                4
            } else if a.1 < b.1 {
                2
            } else {
                1
            };
            let reverse = match forward {
                8 => 4,
                4 => 8,
                2 => 1,
                _ => 2,
            };
            c.line(
                x,
                y,
                if i == 0 {
                    forward
                } else if i == length {
                    reverse
                } else {
                    forward | reverse
                },
            )?;
        }
    }
    Ok(())
}

fn arrow(c: &mut Canvas, points: &[Point]) -> Result<(), ()> {
    let Some(pair) = points.windows(2).last() else {
        return Err(());
    };
    let (a, b) = (pair[0], pair[1]);
    let glyph = if a.0 < b.0 {
        "▶"
    } else if a.0 > b.0 {
        "◀"
    } else if a.1 < b.1 {
        "▼"
    } else {
        "▲"
    };
    c.text(b.0, b.1, glyph)
}

fn edge_label(c: &mut Canvas, points: &[Point], label: &str) -> Result<(), ()> {
    let lines: Vec<_> = label.lines().collect();
    let width = lines.iter().map(|line| line.width()).max().unwrap_or(0);
    // 从目标端向源端找空位，让分叉标签靠近各自分支
    for pair in points.windows(2).rev() {
        let (a, b) = (pair[0], pair[1]);
        for y in a.1.min(b.1)..=a.1.max(b.1) {
            for x in a.0.min(b.0)..=a.0.max(b.0) {
                for (cx, cy) in [
                    (x + 1, y),
                    (x, y.saturating_sub(lines.len())),
                    (x, y + 1),
                    (x, y + 2),
                ] {
                    if lines
                        .iter()
                        .enumerate()
                        .all(|(row, _)| c.vacant(cx, cy + row, width))
                    {
                        for (row, line) in lines.iter().enumerate() {
                            c.text(cx, cy + row, line)?;
                        }
                        return Ok(());
                    }
                }
            }
        }
    }
    Err(())
}
