//! 仅在上游路由穿过节点时，在有界显示网格中寻找最短正交绕行
use figurehead::core::Database;
use figurehead::plugins::flowchart::{
    FlowchartDatabase, FlowchartLayoutResult,
};
use std::collections::VecDeque;
type Point = (usize, usize);

/// 已定位节点是不可穿越障碍；保留两端锚点，失败不返回残缺连线
pub(super) fn route(
    points: &[Point],
    layout: &FlowchartLayoutResult,
    db: &FlowchartDatabase,
) -> Result<Vec<Point>, ()> {
    let start = *points.first().ok_or(())?;
    let endpoint = *points.last().ok_or(())?;
    let before = *points
        .get(points.len().checked_sub(2).ok_or(())?)
        .ok_or(())?;
    let end = (
        endpoint
            .0
            .checked_add_signed(
                (before.0 as isize - endpoint.0 as isize).signum(),
            )
            .ok_or(())?,
        endpoint
            .1
            .checked_add_signed(
                (before.1 as isize - endpoint.1 as isize).signum(),
            )
            .ok_or(())?,
    );
    let w = layout.width;
    let h = layout.height;
    if end.0 >= w || end.1 >= h {
        return Err(());
    }
    let mut blocked = vec![false; w * h];
    for n in layout.nodes.iter().filter(|n| db.get_node(&n.id).is_some()) {
        for y in n.y..n.y + n.height {
            for x in n.x..n.x + n.width {
                blocked[y * w + x] = true;
            }
        }
    }
    // 从侧边跨越子图边框，完整标题行不可穿越。
    for s in &layout.subgraphs {
        for x in s.x..s.x + s.width {
            blocked[s.y * w + x] = true;
        }
    }
    let origin = start.1 * w + start.0;
    let target = end.1 * w + end.0;
    if blocked[origin] || blocked[target] {
        return Err(());
    }
    blocked[endpoint.1 * w + endpoint.0] = true;
    let mut previous = vec![usize::MAX; w * h];
    previous[origin] = origin;
    let mut queue = VecDeque::from([origin]);
    while let Some(index) = queue.pop_front() {
        if index == target {
            break;
        }
        let x = index % w;
        let y = index / w;
        let neighbors = [
            x.checked_sub(1).map(|x| (x, y)),
            (x + 1 < w).then_some((x + 1, y)),
            y.checked_sub(1).map(|y| (x, y)),
            (y + 1 < h).then_some((x, y + 1)),
        ];
        for (nx, ny) in neighbors.into_iter().flatten() {
            let next = ny * w + nx;
            if !blocked[next] && previous[next] == usize::MAX {
                previous[next] = index;
                queue.push_back(next);
            }
        }
    }
    if previous[target] == usize::MAX {
        return Err(());
    }
    let mut path = vec![end];
    let mut index = target;
    while index != origin {
        index = previous[index];
        path.push((index % w, index / w));
    }
    path.reverse();
    // 只保留转角，后续画线和标签放置不必逐单元格重复工作
    let mut result = vec![start];
    for triple in path.windows(3) {
        if (triple[0].0 == triple[1].0) != (triple[1].0 == triple[2].0) {
            result.push(triple[1]);
        }
    }
    result.push(end);
    result.push(endpoint);
    result.dedup();
    Ok(result)
}
