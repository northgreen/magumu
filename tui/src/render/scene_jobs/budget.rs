//! 场景输入与候选单元格按容量计费；共享的既有测量索引继续归UI缓存所有者。
use super::*;
use crate::scene::{Content, Node, Run};
use std::mem::size_of;

fn strings(values: &Vec<String>) -> usize {
    values.iter().fold(
        values.capacity().saturating_mul(size_of::<String>()),
        |bytes, value| bytes.saturating_add(value.capacity()),
    )
}
fn node_bytes(node: &Node) -> usize {
    let content = match &node.content {
        Content::Text { runs, .. } => runs.iter().fold(
            runs.capacity().saturating_mul(size_of::<Run>()),
            |bytes, run| {
                bytes
                    .saturating_add(run.text.capacity())
                    .saturating_add(strings(&run.groups))
                    .saturating_add(
                        run.highlight.as_ref().map_or(0, String::capacity),
                    )
            },
        ),
        Content::Row { children, .. } | Content::Column { children, .. } => {
            children.capacity().saturating_mul(size_of::<u64>())
        }
        _ => 0,
    };
    size_of::<Node>()
        .saturating_add(content)
        .saturating_add(node.highlight.as_ref().map_or(0, String::capacity))
        .saturating_add(node.click.as_ref().map_or(0, |action| {
            action.id.capacity().saturating_add(
                crate::components::data_tree::size(&action.arguments),
            )
        }))
}

pub(super) fn payload_bytes(job: &Job) -> usize {
    let tree = job
        .tree
        .nodes()
        .fold(0usize, |bytes, node| bytes.saturating_add(node_bytes(node)));
    let cells = usize::from(job.key.area.width)
        .saturating_mul(usize::from(job.key.area.height))
        .saturating_mul(size_of::<ratatui::buffer::Cell>());
    size_of::<Job>()
        .saturating_add(tree)
        .saturating_add(cells)
        .saturating_add(
            job.key
                .offsets
                .capacity()
                .saturating_mul(size_of::<(u64, Offset)>()),
        )
        .saturating_add(job.previous.as_ref().map_or(0, |cache| {
            cache.cells.content.iter().fold(
                cache
                    .cells
                    .content
                    .capacity()
                    .saturating_mul(size_of::<ratatui::buffer::Cell>()),
                |bytes, cell| bytes.saturating_add(cell.symbol().len()),
            )
        }))
}
