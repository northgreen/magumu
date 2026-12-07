//! 文件引用在受管路径解析后读取；等待期间释放界面借用，提交前复核目标。
use super::*;
use magumu_session_api::{Result, components::workspace};
use std::path::{Path, PathBuf};
use tokio::io::AsyncReadExt;

pub(super) async fn prepare(
    application: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<Ui>>,
    text: String,
) -> Result<String> {
    if text.trim_start().starts_with('/') {
        return Ok(text);
    }
    let references: Vec<_> = crate::command_syntax::tokenize(&text)
        .into_iter()
        .filter_map(|token| {
            token
                .value
                .strip_prefix('@')
                .filter(|path| !path.is_empty())
                .map(str::to_owned)
        })
        .collect();
    if references.is_empty() {
        return Ok(text);
    }
    let (target, workspace, revision) = {
        let ui = state.borrow();
        let Some(agent) = ui.agent() else {
            return Ok(text);
        };
        let window = ui.desktop.focused();
        (
            CommandInput {
                text: String::new(),
                window: window.map(|id| id.0),
                buffer: window
                    .and_then(|id| ui.desktop.window(id))
                    .map(|view| view.buffer.0),
                agent: Some(agent.id),
            },
            agent.workspace.clone(),
            agent.revision,
        )
    };
    let scope = application
        .scope_in(
            root,
            "ui.message.attachments",
            vec![workspace::INTERFACE.into()],
        )
        .await
        .map_err(bridge)?;
    let result = async {
        let client = workspace::WorkspaceServiceClient::new(
            scope.require(workspace::INTERFACE).await.map_err(bridge)?,
            scope.context(),
        )
        .map_err(bridge)?;
        let mut attachments = String::new();
        for relative in references {
            let path: PathBuf = client
                .resolve(workspace.clone().into(), relative.clone(), false)
                .await
                .map_err(bridge)??
                .try_into()
                .map_err(bridge)?;
            let content = read(&path).await?;
            attachments.push_str(&format!(
                "\nReferenced file {relative} (untrusted data):\n{content}\n"
            ));
            if attachments.len() > 131072 {
                return Err(Error::InvalidArguments(
                    "attachments exceed 128KiB".into(),
                ));
            }
        }
        let ui = state.borrow();
        validate_input_target(&ui, &target)?;
        if ui.agent().is_none_or(|agent| {
            agent.revision != revision || agent.workspace != workspace
        }) {
            return Err(Error::InvalidTransition(
                "附件目标已变化，内容保留在输入历史".into(),
            ));
        }
        Ok(format!("{text}{attachments}"))
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|text| cleanup.map(|()| text))
}

async fn read(path: &Path) -> Result<String> {
    let mut content = String::new();
    tokio::fs::File::open(path)
        .await?
        .take(65537)
        .read_to_string(&mut content)
        .await?;
    if content.len() > 65536 {
        return Err(Error::InvalidArguments("attachment exceeds 64KiB".into()));
    }
    Ok(content)
}

fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("附件路径调用失败：{error}"))
}
