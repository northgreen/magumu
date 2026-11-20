//! 详情绑定固定(run,call)且校验agent，不随新调用或焦点变化静默重定向
use super::*;
use crate::components::document::{NativeBlock, ToolRef};
pub(super) fn build(ui: &Ui, agent: Option<Id>, query: &str) -> Projection {
    let reference = serde_json::from_str::<ToolRef>(query).ok();
    let source = reference.as_ref().and_then(|reference| {
        ui.snapshot.tools.iter().find(|source| {
            Some(source.agent) == agent
                && source.run == reference.run
                && source.id == reference.call
        })
    });
    let Some(source) = source else {
        return Projection::text("没有匹配的工具记录；在对话中点击工具卡片后按F5".into());
    };
    let mut blocks = vec![NativeBlock {
        lines: vec![Line::styled(
            format!(
                "工具详情 · {} · {} · Run #{} · 代次 {} · {}",
                safe(&source.name),
                safe(&source.id),
                source.run,
                source.tool_generation,
                safe(&source.state)
            ),
            Style::default().fg(if source.error.is_some() {
                Color::LightRed
            } else {
                ACCENT
            }),
        )]
        .into(),
        ..Default::default()
    }];
    if let Some(error) = &source.error {
        blocks.push(NativeBlock {
            lines: styled_text(&error.to_string()).into(),
            ..Default::default()
        });
    }
    if let Some(view) = ui
        .tool_details
        .get(&(source.run, source.id.clone()))
        .filter(|view| view.source == *source)
    {
        if let Some(error) = &view.error {
            blocks.push(NativeBlock {
                lines: vec![Line::styled(
                    format!("展示回退：{error}"),
                    Style::default().fg(MUTED),
                )]
                .into(),
                ..Default::default()
            });
        }
        if let Some(content) = &view.blocks {
            blocks.extend(content.iter().cloned());
        }
        blocks.push(NativeBlock {
            lines: vec![Line::styled(
                "完整原始记录（真实参数、状态与结果）",
                Style::default().fg(ACCENT),
            )]
            .into(),
            ..Default::default()
        });
        blocks.push(NativeBlock {
            lines: view.raw.clone(),
            ..Default::default()
        });
    } else {
        blocks.push(NativeBlock {
            lines: vec![Line::raw("正在准备详情与原始记录…")].into(),
            ..Default::default()
        });
    }
    Projection {
        blocks,
        lines: vec![],
        items: vec![],
        pages: vec![],
    }
}
