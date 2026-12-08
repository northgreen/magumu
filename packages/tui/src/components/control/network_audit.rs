//! 网络检视复用inspect浮层与命令语法；查询、分页和导出均不发送HTTP。
use super::*;
use crate::scene::text::Line;
use magumu_session_api::{Result, network_audit::Client};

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
                "网络审计 请求#{id} 尝试={} {} {}",
                record.start.correlation.attempt,
                purpose_label(record.start.purpose),
                outcome_label(record.outcome),
            )),
            Line::from(format!(
                "结构投影页={index} 下一页={} 缺口={}",
                opt_display(page.next),
                page.gap
            )),
            Line::from("凭据、URL凭据/敏感查询、图片和opaque已脱敏；Esc关闭"),
        ];
        if let Some(part) = page.part {
            lines.push(Line::from(format!(
                "方向：{} 采集模式：{}",
                direction_label(part.direction),
                mode_label(part.mode),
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
            Line::from("网络审计 请求列表（每页 20 条）"),
            Line::from(format!(
                "缺口={} 已淘汰={} 下一页={}",
                page.gaps,
                page.evicted,
                opt_display(page.next)
            )),
            Line::from(
                "/inspect network list AFTER；body ID PART；export ID 绝对路径",
            ),
            Line::from("仅记录经受管传输发出的请求；按 Esc 关闭"),
        ];
        for record in page.records {
            lines.push(Line::from(format!(
                "#{} {} 请求={} 尝试={} {} 状态={} 字节={} 缺口={}",
                record.id,
                purpose_label(record.start.purpose),
                opt_display(record.start.correlation.request),
                record.start.correlation.attempt,
                outcome_label(record.outcome),
                opt_display(record.progress.status),
                opt_display(record.progress.received_bytes),
                record.gap
            )));
            lines.push(Line::from(format!(
                "  agent={} task={} run={} session={} 重试={}",
                opt_display(record.start.correlation.agent),
                opt_display(record.start.correlation.task),
                opt_display(record.start.correlation.run),
                opt_display(record.start.correlation.session),
                retry_label(record.retry.as_ref()),
            )));
            lines.push(Line::from(format!(
                "  项目={} {} 开始={} 结束={} 阶段={} 已发送={} 已调用={} 分块={}",
                record
                    .start
                    .correlation
                    .project
                    .as_deref()
                    .unwrap_or("-"),
                record.start.route,
                record.started_ms,
                opt_display(record.finished_ms),
                record.progress.phase,
                opt_display(record.progress.sent_bytes),
                record.progress.send_invoked,
                opt_display(record.progress.chunks),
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

fn opt_display<T: ToString>(value: Option<T>) -> String {
    value.map_or_else(|| "-".into(), |v| v.to_string())
}

fn purpose_label(
    purpose: magumu_session_api::network_audit::Purpose,
) -> &'static str {
    use magumu_session_api::network_audit::Purpose;
    match purpose {
        Purpose::Chat => "对话补全",
        Purpose::Responses => "响应接口",
        Purpose::Discovery => "模型发现",
        Purpose::Embedding => "向量嵌入",
        Purpose::Rerank => "候选重排",
        Purpose::Mcp => "MCP",
        Purpose::OAuth => "OAuth",
    }
}

fn outcome_label(
    outcome: Option<magumu_session_api::network_audit::Outcome>,
) -> &'static str {
    use magumu_session_api::network_audit::Outcome;
    match outcome {
        None => "进行中",
        Some(Outcome::Completed) => "已完成",
        Some(Outcome::HttpRejected) => "HTTP 拒绝",
        Some(Outcome::Transport) => "传输错误",
        Some(Outcome::Timeout) => "超时",
        Some(Outcome::Cancelled) => "已取消",
        Some(Outcome::Protocol) => "协议错误",
        Some(Outcome::Interrupted) => "已中断",
    }
}

fn direction_label(
    direction: magumu_session_api::network_audit::Direction,
) -> &'static str {
    use magumu_session_api::network_audit::Direction;
    match direction {
        Direction::Request => "请求",
        Direction::Response => "响应",
    }
}

fn mode_label(
    mode: magumu_session_api::network_audit::CaptureMode,
) -> &'static str {
    use magumu_session_api::network_audit::CaptureMode;
    match mode {
        CaptureMode::Structure => "结构投影",
        CaptureMode::Body => "正文脱敏",
    }
}

fn retry_label(
    retry: Option<&magumu_session_api::network_audit::RetryDecision>,
) -> String {
    match retry {
        None => "-".into(),
        Some(r) if r.scheduled => format!("已调度({}ms)", r.delay_ms),
        Some(_) => "未调度".into(),
    }
}
