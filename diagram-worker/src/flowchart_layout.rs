//! 为严格上游布局补充标题通道和源锚点，不改变节点或边的业务身份。
use super::cells::Canvas;
use figurehead::plugins::flowchart::{FlowchartLayoutResult, PositionedEdge};

/// 标题下预留两个空行，使入边能绕过标题后仍沿节点法线进入。
/// 同行标题只插入一行；同步变换所有矩形、端点及分叉坐标。
pub(super) fn separate_subgraph_titles(layout: &mut FlowchartLayoutResult) {
    let mut rows: Vec<_> = layout.subgraphs.iter().map(|s| s.y).collect();
    rows.sort_unstable();
    rows.dedup();
    if rows.is_empty() {
        return;
    }
    // 两侧各留一列外部通道，跨子图边可从侧面进入，不穿标题行。
    for n in &mut layout.nodes {
        n.x += 1;
    }
    for s in &mut layout.subgraphs {
        s.x += 1;
    }
    for edge in &mut layout.edges {
        for point in edge
            .waypoints
            .iter_mut()
            .chain(edge.junction.iter_mut())
            .chain(edge.merge_junction.iter_mut())
        {
            point.0 += 1;
        }
    }
    layout.width += 2;
    for row in rows.into_iter().rev() {
        for n in &mut layout.nodes {
            if n.y > row {
                n.y += 1;
            } else if n.y + n.height > row {
                n.height += 1;
            }
        }
        for s in &mut layout.subgraphs {
            if s.y > row {
                s.y += 1;
            } else if s.y + s.height > row {
                s.height += 1;
            }
        }
        for edge in &mut layout.edges {
            for point in edge
                .waypoints
                .iter_mut()
                .chain(edge.junction.iter_mut())
                .chain(edge.merge_junction.iter_mut())
            {
                if point.1 > row {
                    point.1 += 1;
                }
            }
        }
        layout.height += 1;
    }
}

/// 源锚点与分叉点重合时，零长度段仍须保留朝向源节点的连接位。
pub(super) fn source_connection(
    canvas: &mut Canvas,
    edge: &PositionedEdge,
    layout: &FlowchartLayoutResult,
) -> Result<(), ()> {
    let &(x, y) = edge.waypoints.first().ok_or(())?;
    let rect = layout
        .nodes
        .iter()
        .find(|n| n.id == edge.from_id)
        .map(|n| (n.x, n.y, n.width, n.height))
        .or_else(|| {
            layout
                .subgraphs
                .iter()
                .find(|s| s.id == edge.from_id)
                .map(|s| (s.x, s.y, s.width, s.height))
        });
    let (nx, ny, w, h) = rect.ok_or(())?;
    let mask = if x < nx {
        8
    } else if x >= nx + w {
        4
    } else if y < ny {
        2
    } else if y >= ny + h {
        1
    } else {
        return Err(());
    };
    canvas.line(x, y, mask)
}
