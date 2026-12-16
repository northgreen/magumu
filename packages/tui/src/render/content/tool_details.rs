//! 详情绑定固定(run,call)且校验agent，不随新调用或焦点变化静默重定向
use super::*;
use crate::components::{
    document::{NativeBlock, ToolRef},
    history_pages::detail,
    tool_presenters,
};
use magumu_session_api::ToolExecution;

pub(in crate::render) fn historical(
    ui: &Ui,
    buffer: crate::framework::BufferId,
) -> Option<Projection> {
    if !detail::bound(ui, buffer) {
        return None;
    }
    Some(match detail::result(ui, buffer) {
        Some(Ok(Some(view))) => project(ui, &view.source, Some(view)),
        Some(Ok(None)) => {
            Projection::text("该来源没有已归档的工具执行记录".into())
        }
        Some(Err(error)) => {
            Projection::text(format!("历史工具读取失败：{error}"))
        }
        None => Projection::text("正在核验历史工具记录…".into()),
    })
}
pub(super) fn build(
    ui: &Ui,
    agent: Option<Id>,
    reference: Option<&ToolRef>,
) -> Projection {
    let source = reference.and_then(|reference| {
        ui.snapshot.tools.iter().find(|source| {
            Some(source.agent) == agent
                && source.run == reference.run
                && source.id == reference.call
        })
    });
    let Some(source) = source else {
        return Projection::text(
            "没有匹配的工具记录；在对话中点击工具卡片后按F5".into(),
        );
    };
    let view = ui
        .tool_details
        .get(&(source.run, source.id.clone()))
        .filter(|view| view.source == *source);
    project(ui, source, view)
}

fn project(
    ui: &Ui,
    source: &ToolExecution,
    view: Option<&tool_presenters::View>,
) -> Projection {
    let mut blocks = vec![NativeBlock {
        lines: vec![Line::styled(
            format!(
                "工具详情 · {} · Run #{} · 版本 {} · {}",
                safe(&source.name),
                source.run,
                source.tool_generation,
                safe(crate::feedback::tool_state(&source.state))
            ),
            Style::group(if source.error.is_some() {
                "diagnostic.error"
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
    blocks.extend(crate::images::tool_blocks(&ui.snapshot, source));
    if let Some(view) = view {
        if let Some(error) = &view.error {
            blocks.push(NativeBlock {
                lines: vec![Line::styled(
                    format!("展示回退：{error}"),
                    Style::group(MUTED),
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
                Style::group(ACCENT),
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
