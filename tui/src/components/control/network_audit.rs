//! 网络检视复用inspect浮层与命令语法；查询、分页和导出均不发送HTTP。
use super::*;
use crate::scene::text::Line;
use magumu_orchestration::{Result, network_audit::Client};

pub(super) async fn execute(
    control: &Control,
    request: CommandInput,
) -> Result<InputReply> {
    let syntax = crate::commands::builtin_syntax("/inspect")
        .ok_or_else(|| Error::Protocol("inspect syntax unavailable".into()))?;
    let parsed = syntax.parse(&request.text).map_err(|_| {
        Error::InvalidArguments(
            "/inspect network [list AFTER|body ID PART|export ID 绝对路径]"
                .into(),
        )
    })?;
    let argument = |id: &str| {
        parsed
            .arguments
            .iter()
            .find(|argument| argument.id == id)
            .map(|argument| argument.value.clone())
    };
    let number = |id: &str| -> Result<u64> {
        argument(id)
            .map(|value| value.parse::<u64>())
            .transpose()
            .map_err(|_| Error::InvalidArguments("审计页号无效".into()))
            .map(|value| value.unwrap_or(0))
    };
    let buffer = request.buffer.map(crate::framework::BufferId);
    let revision = {
        let ui = control.state.borrow();
        validate_input_target(&ui, &request)?;
        buffer.and_then(|buffer| ui.desktop.buffer(buffer).map(|b| b.revision))
    };
    let audit = Client::new(control.application.clone());
    let lines = if let Some(destination) = argument("destination") {
        let path = std::path::PathBuf::from(destination);
        if !path.is_absolute() {
            return Err(Error::InvalidArguments(
                "审计导出须指定绝对路径".into(),
            ));
        }
        audit.export(number("request")?, &path).await?;
        vec![Line::from("网络审计脱敏导出完成（新文件0600）")]
    } else if argument("request").is_some() {
        let id = number("request")?;
        let index = u32::try_from(number("part")?)
            .map_err(|_| Error::InvalidArguments("审计页号超限".into()))?;
        let record = audit.record(id).await?;
        let page = audit.body(id, index).await?;
        let mut lines = vec![
            Line::from(format!(
                "网络审计 请求#{id} attempt={} {:?} {:?}",
                record.start.correlation.attempt,
                record.start.purpose,
                record.outcome
            )),
            Line::from(format!(
                "结构投影页={index} next={:?} gap={}",
                page.next, page.gap
            )),
            Line::from("凭据、URL凭据/敏感查询、图片和opaque已脱敏；Esc关闭"),
        ];
        if let Some(part) = page.part {
            lines.push(Line::from(format!(
                "方向：{:?} 采集模式：{:?}",
                part.direction, part.mode
            )));
            lines.extend(
                part.json.lines().map(|line| Line::from(line.to_owned())),
            );
        } else {
            lines.push(Line::from("没有采集内容；默认只记录元数据"));
        }
        lines
    } else {
        let page = audit.page(number("after")?, 20).await?;
        let mut lines = vec![
            Line::from("网络审计 请求列表（每页20条，零额外HTTP）"),
            Line::from(format!(
                "gaps={} evicted={} next={:?}",
                page.gaps, page.evicted, page.next
            )),
            Line::from(
                "/inspect network list AFTER；body ID PART；export ID 绝对路径",
            ),
            Line::from("第三方组件自发IO未受强制审计；Esc关闭"),
        ];
        for record in page.records {
            lines.push(Line::from(format!(
                "#{} {:?} request={:?} attempt={} {:?} status={:?} bytes={} gap={}",
                record.id,
                record.start.purpose,
                record.start.correlation.request,
                record.start.correlation.attempt,
                record.outcome,
                record.progress.status,
                record
                    .progress
                    .received_bytes
                    .map(|bytes| bytes.to_string())
                    .unwrap_or_else(|| "Unknown".into()),
                record.gap
            )));
            lines.push(Line::from(format!(
                "  agent={:?} task={:?} run={:?} session={:?} retry={:?}",
                record.start.correlation.agent,
                record.start.correlation.task,
                record.start.correlation.run,
                record.start.correlation.session,
                record.retry
            )));
            lines.push(Line::from(format!(
                "  project={:?} {} started={} finished={:?} phase={} sent={:?} send_invoked={} chunks={}",
                record.start.correlation.project, record.start.route,
                record.started_ms, record.finished_ms, record.progress.phase,
                record.progress.sent_bytes, record.progress.send_invoked,
                record.progress.chunks.map(|chunks| chunks.to_string())
                    .unwrap_or_else(|| "Unknown".into()),
            )));
        }
        lines
    };
    let mut ui = control.state.borrow_mut();
    validate_input_target(&ui, &request)?;
    let current =
        buffer.and_then(|buffer| ui.desktop.buffer(buffer).map(|b| b.revision));
    if current != revision {
        return Err(Error::InvalidTransition("审计检视目标已变化".into()));
    }
    ui.context_inspection_help(lines)?;
    super::super::desktop::touch(&control.changes);
    Ok(reply(&ui, None))
}
