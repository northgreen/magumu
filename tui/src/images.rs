//! 附件显示只消费可信业务引用；像素和协议状态属于终端组件。
pub(crate) mod geometry;
pub(crate) mod terminal;
use crate::components::document::NativeBlock;
use magumu_orchestration::{ContentBlock, ImageRef, Snapshot, ToolExecution};

pub(crate) const PREVIEW_ROWS: u16 = 6;

pub(crate) fn description(image: &ImageRef) -> String {
    crate::render::safe(&format!(
        "图片 {}×{} {} · {}字节 · {}",
        image.width, image.height, image.mime, image.bytes, image.source,
    ))
}

pub(crate) fn content_blocks(content: &[ContentBlock]) -> Vec<NativeBlock> {
    content
        .iter()
        .filter_map(|part| {
            let ContentBlock::Image { image } = part else {
                return None;
            };
            Some(NativeBlock {
                image: Some(image.clone()),
                lines: vec![crate::scene::text::Line::raw(description(image))]
                    .into(),
                ..Default::default()
            })
        })
        .collect()
}

/// 工具审计记录没有另存多模态内容，从原Run内的权威tool消息取同一引用。
pub(crate) fn tool_blocks(
    snapshot: &Snapshot,
    source: &ToolExecution,
) -> Vec<NativeBlock> {
    let Some(agent) = snapshot.agents.get(&source.agent) else {
        return Vec::new();
    };
    let Some(session) = snapshot.sessions.get(&agent.session) else {
        return Vec::new();
    };
    session
        .messages
        .iter()
        .filter(|message| {
            message.role == "tool"
                && message.run == Some(source.run)
                && message.call_id.as_deref() == Some(source.id.as_str())
        })
        .flat_map(|message| content_blocks(&message.blocks))
        .collect()
}
