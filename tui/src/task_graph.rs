//! 权威任务快照的只读泳道图；顺序与业务选择通过 ID 索引关联。
use crate::render::content::ContentItem;
use crate::scene::text::{Line, Style};
use magumu_session_api::{Id, Snapshot, Task, TaskState};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::Arc;

mod dependencies;
mod metadata;
#[cfg(test)]
mod split_tests;
#[cfg(test)]
mod tests;
mod waiting;
#[cfg(test)]
mod waiting_tests;

/// 原生任务元数据随内容租约传递，布局计算只消费拥有型值。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Node {
    pub id: Id,
    pub dependencies: Vec<Id>,
    pub details: String,
}

pub(crate) struct Graph {
    pub lines: Vec<Line<'static>>,
    pub selected: Range<usize>,
    pub nodes: Vec<(Range<usize>, Id)>,
}

/// 视觉移动返回原始 ID 索引，所有管理动作继续使用同一个真实任务。
pub(crate) fn navigate(
    items: &[ContentItem],
    selected: usize,
    delta: isize,
) -> usize {
    let (ordered, _) = order(items);
    let position = ordered.iter().position(|&i| i == selected).unwrap_or(0);
    let next = position
        .saturating_add_signed(delta)
        .min(ordered.len().saturating_sub(1));
    ordered.get(next).copied().unwrap_or(0)
}

/// 列表索引始终使用 Snapshot 的 ID 顺序，拓扑排序只影响视觉位置。
pub(crate) fn items(snapshot: &Snapshot) -> Vec<ContentItem> {
    snapshot
        .tasks
        .values()
        .map(|task| item(snapshot, task))
        .collect()
}

fn item(snapshot: &Snapshot, task: &Task) -> ContentItem {
    let metadata = metadata::project(snapshot, task);
    let executor = task.assigned.map_or_else(
        || "未分配".into(),
        |id| {
            snapshot.agents.get(&id).map_or_else(
                || format!("agent {id}"),
                |agent| format!("{} ({id})", agent.name),
            )
        },
    );
    let dependencies = dependencies::project(snapshot, task);
    let text = crate::render::safe(&format!(
        "#{} {}\n{} · {}\n{} · {}\n原因：{}",
        task.id,
        summary(&task.title),
        metadata.state,
        executor,
        dependencies.description,
        metadata.review,
        summary(&metadata.reason),
    ));
    let mut item =
        ContentItem::new(text).style(Style::group(match task.state {
            TaskState::Failed | TaskState::Interrupted => "diagnostic.error",
            TaskState::Blocked
            | TaskState::AwaitingInput
            | TaskState::AwaitingReview => "diagnostic.warning",
            TaskState::Completed => "ui.accent",
            _ => "ui.text",
        }));
    item.task_node = Some(Arc::new(Node {
        id: task.id,
        dependencies: dependencies.incoming,
        details: detail_preview(&format!(
            "修订 v{} · 父任务 {:?}\n验收：{}\n原因：{}\n{}结果：{}",
            task.revision,
            task.parent,
            task.acceptance,
            metadata.reason,
            metadata.details,
            task.result.as_deref().unwrap_or("—"),
        )),
    }));
    item
}

fn summary(text: &str) -> String {
    let mut chars = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c });
    let mut summary: String = chars.by_ref().take(160).collect();
    if chars.next().is_some() {
        summary.push('…');
    }
    summary
}

/// 选中详情保留有界预览，完整业务记录仍归 Snapshot 与 Journal。
fn detail_preview(text: &str) -> String {
    let mut preview = String::new();
    for (index, line) in text.lines().enumerate() {
        if index >= 128 || preview.len().saturating_add(line.len()) > 65_536 {
            preview.push_str("\n… 详情预览已截断");
            break;
        }
        if index > 0 {
            preview.push('\n');
        }
        preview.push_str(line);
    }
    crate::render::safe(&preview)
}

pub(crate) fn state(state: &TaskState) -> &'static str {
    match state {
        TaskState::Unassigned => "未分配",
        TaskState::Queued => "就绪",
        TaskState::Running => "运行",
        TaskState::AwaitingInput => "等待输入",
        TaskState::Pausing => "暂停中",
        TaskState::Paused => "暂停",
        TaskState::Cancelling => "取消中",
        TaskState::Cancelled => "已取消",
        TaskState::Blocked => "等待依赖",
        TaskState::AwaitingReview => "待审查",
        TaskState::Completed => "完成",
        TaskState::Failed => "阻塞（失败）",
        TaskState::Interrupted => "阻塞（中断）",
    }
}

/// 稳定 Kahn 排序；损坏的循环显式显示，保留所有记录的选择身份。
fn order(items: &[ContentItem]) -> (Vec<usize>, bool) {
    let indices: BTreeMap<_, _> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| Some((item.task_node.as_ref()?.id, i)))
        .collect();
    let mut degrees = vec![0; items.len()];
    let mut children = vec![Vec::new(); items.len()];
    for (index, item) in items.iter().enumerate() {
        if let Some(node) = &item.task_node {
            for dependency in node.dependencies.iter().collect::<BTreeSet<_>>()
            {
                if let Some(&parent) = indices.get(dependency) {
                    degrees[index] += 1;
                    children[parent].push(index);
                }
            }
        }
    }
    let mut ready: BTreeSet<_> = degrees
        .iter()
        .enumerate()
        .filter_map(|(i, degree)| (*degree == 0).then_some(i))
        .collect();
    let mut ordered = Vec::with_capacity(items.len());
    while let Some(index) = ready.pop_first() {
        ordered.push(index);
        for &child in &children[index] {
            degrees[child] -= 1;
            if degrees[child] == 0 {
                ready.insert(child);
            }
        }
    }
    let cyclic = ordered.len() != items.len();
    if cyclic {
        let seen: BTreeSet<_> = ordered.iter().copied().collect();
        ordered.extend((0..items.len()).filter(|i| !seen.contains(i)));
    }
    (ordered, cyclic)
}

#[derive(Clone, Copy)]
struct Edge {
    from: usize,
    to: usize,
}

/// 按窗口宽度限制泳道数；溢出连线由节点的精确前置 ID 列表表达。
/// 空间为 O(V+E)，画布宽度最多 17 列，正文使用既有场景折行。
pub(crate) fn layout(
    items: &[ContentItem],
    selection: usize,
    width: u16,
) -> Graph {
    if items.is_empty() {
        return Graph {
            lines: vec![Line::raw("暂无任务 · 依赖图随快照更新")],
            selected: 0..1,
            nodes: vec![],
        };
    }
    let (ordered, cyclic) = order(items);
    let positions: BTreeMap<_, _> = ordered
        .iter()
        .enumerate()
        .filter_map(|(row, &i)| Some((items[i].task_node.as_ref()?.id, row)))
        .collect();
    let lanes = usize::from(width.saturating_sub(18) / 2).clamp(1, 8);
    let (edges, overflow) = edges(items, &ordered, &positions, lanes);
    let header = if cyclic {
        "依赖图异常：检测到环 · 操作仍按任务 ID 定址"
    } else if overflow {
        "DAG ↓ · 泳道已折叠，完整边见前置 ID · ↑↓选择"
    } else {
        "DAG ↓ · 前置 → 后继 · ↑↓选择 · a验收 p暂停 r恢复"
    };
    let mut graph = Graph {
        lines: vec![Line::styled(header, Style::group("ui.muted"))],
        selected: 0..1,
        nodes: Vec::with_capacity(items.len()),
    };
    for (row, &index) in ordered.iter().enumerate() {
        append_node(&mut graph, &items[index], index == selection, row, &edges);
    }
    graph
}

fn edges(
    items: &[ContentItem],
    ordered: &[usize],
    positions: &BTreeMap<Id, usize>,
    lanes: usize,
) -> (Vec<Vec<Edge>>, bool) {
    let mut edges: Vec<Vec<Edge>> = vec![Vec::new(); lanes];
    let mut overflow = false;
    let mut pending = Vec::new();
    for (to, &index) in ordered.iter().enumerate() {
        let Some(node) = &items[index].task_node else {
            continue;
        };
        for id in node.dependencies.iter().collect::<BTreeSet<_>>() {
            let Some(&from) = positions.get(id) else {
                continue;
            };
            if from >= to {
                continue;
            }
            pending.push((from, to));
        }
    }
    pending.sort_unstable();
    for (from, to) in pending {
        // 同一泳道上的区间互斥，分叉与汇合保持各自的线段。
        let lane = edges
            .iter_mut()
            .find(|lane| lane.last().is_none_or(|edge| edge.to <= from));
        if let Some(lane) = lane {
            lane.push(Edge { from, to });
        } else {
            overflow = true;
        }
    }
    (edges, overflow)
}

fn prefix(row: usize, edges: &[Vec<Edge>], connector: bool) -> String {
    let mut glyphs = Vec::with_capacity(edges.len());
    for lane in edges {
        let end = lane.partition_point(|e| e.from <= row);
        let edge = end
            .checked_sub(1)
            .and_then(|i| lane.get(i))
            .filter(|e| row <= e.to && (connector || row < e.to));
        let arriving = edge.is_some_and(|e| e.to == row)
            || end
                .checked_sub(2)
                .and_then(|i| lane.get(i))
                .is_some_and(|e| e.to == row);
        let glyph = match edge {
            Some(_) if connector && arriving => '▼',
            Some(e) if connector && e.from == row => '┌',
            Some(_) => '│',
            None => ' ',
        };
        glyphs.push(glyph);
    }
    let start = connector
        .then(|| glyphs.iter().position(|c| matches!(c, '▼' | '┌')))
        .flatten();
    glyphs
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let line = start.is_some_and(|start| i >= start);
            let c = match (*c, line) {
                (' ', true) => '─',
                ('│', true) => '┼',
                _ => *c,
            };
            format!("{c}{}", if line { '─' } else { ' ' })
        })
        .collect()
}

fn append_node(
    graph: &mut Graph,
    item: &ContentItem,
    selected: bool,
    row: usize,
    edges: &[Vec<Edge>],
) {
    let start = graph.lines.len();
    let style = if selected {
        item.style.clone().patch(Style::group("ui.selected"))
    } else {
        item.style.clone()
    };
    for (line, text) in item.text.lines().enumerate() {
        let prefix = prefix(row, edges, line == 0);
        let marker = if line == 0 {
            if selected { "▸" } else { "●" }
        } else {
            " "
        };
        graph.lines.push(Line::styled(
            format!("{prefix}{marker} {text}"),
            style.clone(),
        ));
    }
    if selected && let Some(node) = &item.task_node {
        for detail in node.details.lines() {
            graph.lines.push(Line::styled(
                format!("{}  {detail}", prefix(row, edges, false)),
                Style::group("ui.text"),
            ));
        }
        graph.selected = start..graph.lines.len();
    }
    if let Some(node) = &item.task_node {
        graph.nodes.push((start..graph.lines.len(), node.id));
    }
}
