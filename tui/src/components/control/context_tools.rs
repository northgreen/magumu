//! 用户ctx命令转交私有组件；JSON为工具输入边缘，界面保持字面展示。
use super::*;
use composition_compat::Data;
use magumu_orchestration::components::context_tools::{
    ContextToolsClient, INTERFACE,
};

fn parse(
    text: &str,
) -> magumu_orchestration::Result<(String, serde_json::Value)> {
    let text = text.trim_start();
    let tail = text.strip_prefix("/ctx ").ok_or_else(usage)?.trim_start();
    let split = tail.find(char::is_whitespace).ok_or_else(usage)?;
    let name = &tail[..split];
    if !matches!(name, "memory" | "note" | "search" | "expand" | "reduce") {
        return Err(usage());
    }
    let value = composition_config::strict::parse(tail[split..].trim())
        .map_err(magumu_orchestration::Error::from)?;
    if !value.is_object() {
        return Err(usage());
    }
    Ok((name.into(), value))
}
fn usage() -> Error {
    Error::InvalidArguments(
        "/ctx memory|note|search|expand|reduce {JSON参数}".into(),
    )
}

pub(super) async fn execute(
    control: &Control,
    request: CommandInput,
) -> magumu_orchestration::Result<InputReply> {
    let (tool, arguments) = parse(&request.text)?;
    let agent = request
        .agent
        .ok_or_else(|| Error::Unknown("agent".into()))?;
    let scope = control
        .application
        .scope("ui.ctx", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let client =
            ContextToolsClient::new(object, scope.context()).map_err(bridge)?;
        client
            .execute(agent, tool, Data::from_json(arguments).map_err(bridge)?)
            .await
            .map_err(bridge)?
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    let output = result.and_then(|output| cleanup.map(|_| output))?;
    let text =
        serde_json::to_string_pretty(&output.into_json().map_err(bridge)?)?;
    let lines = text
        .lines()
        .map(|line| crate::scene::text::Line::from(line.to_owned()))
        .collect();
    let mut ui = control.state.borrow_mut();
    validate_input_target(&ui, &request)?;
    ui.context_inspection_help(lines)?;
    super::super::desktop::touch(&control.changes);
    Ok(reply(&ui, None))
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("ctx界面调用：{error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn raw_json_is_preserved_and_only_five_tools_are_accepted() {
        let (name, args) =
            parse("/ctx search {\"query\":\"a b\",\"from\":\"2026-11-26\"}")
                .unwrap();
        assert_eq!(name, "search");
        assert_eq!(args["query"], "a b");
        for input in [
            "/ctx nope {}",
            "/ctx memory []",
            "/ctx memory {\"action\":\"read\",\"action\":\"write\"}",
        ] {
            assert!(parse(input).is_err());
        }
    }
}
