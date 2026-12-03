//! 只读检视的异步命令路径；等待期间不持有Desktop借用，返回后复核原目标。
use super::*;
use magumu_orchestration::{
    ContextInspectionRequest, Result,
    components::inspection::InspectionServiceClient,
};
mod format;

struct Options {
    page: usize,
    draft: Option<String>,
}
fn usage() -> Error {
    Error::InvalidArguments(
        "/inspect context [--page 正整数] [-- 临时正文]".into(),
    )
}
fn parse(text: &str) -> Result<Options> {
    let separator = text
        .match_indices("--")
        .find(|(index, _)| {
            text[..*index]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace)
                && text[*index + 2..]
                    .chars()
                    .next()
                    .is_some_and(char::is_whitespace)
        })
        .map(|(index, _)| index);
    let (head, draft) = separator.map_or((text, None), |index| {
        let tail = &text[index + 2..];
        let delimiter = tail.chars().next().unwrap().len_utf8();
        (&text[..index], Some(tail[delimiter..].to_owned()))
    });
    let mut words = head.split_whitespace();
    if words.next() != Some("/inspect") || words.next() != Some("context") {
        return Err(usage());
    }
    let page = match words.next() {
        None => 1,
        Some("--page") => words
            .next()
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|page| (1..=1_000_000).contains(page))
            .ok_or_else(usage)?,
        _ => return Err(usage()),
    };
    if words.next().is_some() {
        return Err(usage());
    }
    Ok(Options { page, draft })
}

pub(super) async fn execute(
    control: &Control,
    request: CommandInput,
) -> Result<InputReply> {
    let options = parse(&request.text)?;
    let buffer =
        crate::framework::BufferId(request.buffer.ok_or_else(|| {
            Error::InvalidTransition("没有检视目标窗口".into())
        })?);
    let agent = request
        .agent
        .ok_or_else(|| Error::Unknown("agent".into()))?;
    let revision = {
        let ui = control.state.borrow();
        validate_input_target(&ui, &request)?;
        ui.desktop
            .buffer(buffer)
            .ok_or_else(|| Error::Unknown("Buffer".into()))?
            .revision
    };
    let scope = control
        .application
        .scope(
            "ui.inspect_context",
            vec![
                magumu_orchestration::components::inspection::INTERFACE.into(),
            ],
        )
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?;
    let result = async {
        let object = scope
            .require(magumu_orchestration::components::inspection::INTERFACE)
            .await
            .map_err(|error| Error::Protocol(error.to_string()))?;
        let inspector = InspectionServiceClient::new(object, scope.context())
            .map_err(|error| Error::Protocol(error.to_string()))?;
        inspector
            .inspect(ContextInspectionRequest {
                agent,
                draft: options.draft,
            })
            .await
            .map_err(|error| Error::Protocol(error.to_string()))?
    }
    .await;
    let cleanup = scope
        .close()
        .await
        .map_err(|error| Error::Protocol(error.to_string()));
    let report = result.and_then(|report| cleanup.map(|_| report))?;
    let model = report.model.clone();
    let status = report.context_usage.as_ref().map(|usage| {
        crate::ContextStatus::from_usage(
            report.agent,
            report.revision,
            crate::ContextOrigin::Candidate,
            usage,
        )
    });
    let translation = control.state.borrow().translation.clone();
    let text = tokio::task::spawn_blocking(move || {
        format::localized_page(&report, options.page, &translation)
    })
    .await
    .map_err(|_| Error::Protocol("上下文检视排版任务失败".into()))??;
    let mut ui = control.state.borrow_mut();
    validate_input_target(&ui, &request)?;
    let current = ui
        .desktop
        .buffer(buffer)
        .ok_or_else(|| Error::Unknown("Buffer".into()))?;
    if current.revision != revision
        || ui.agent().is_none_or(|agent| agent.model != model)
    {
        return Err(Error::InvalidTransition(
            "检视目标或输入已变化，预览未覆盖当前窗口".into(),
        ));
    }
    ui.context_status = status;
    ui.context_inspection_help(text)?;
    super::super::desktop::touch(&control.changes);
    Ok(reply(&ui, None))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_only_explicit_inspection_and_preserves_draft_whitespace() {
        let plain = parse("/inspect context").unwrap();
        assert_eq!(plain.page, 1);
        assert!(plain.draft.is_none());
        let options =
            parse("/inspect context --page 2 --   code\n  next").unwrap();
        assert_eq!(options.page, 2);
        assert_eq!(options.draft.as_deref(), Some("  code\n  next"));
        for text in [
            "/inspect",
            "/inspect other",
            "/inspect context --page 0",
            "/inspect context --page nope",
            "/inspect context --unknown",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }
}
