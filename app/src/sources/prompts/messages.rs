//! 预设的界面消息；模板正文和元数据原文始终留在数据路径。
use magumu_i18n::{Argument, Arguments, Message};
use magumu_tui::localization::LocaleServiceClient;

pub const DIRECTORY_TITLE: &str = "prompt-title";
pub const COMMAND_DESCRIPTION: &str = "command-prompt";
pub const METADATA_SHOWN: &str = "prompt-shown";
pub const DIRECTORY_CHANGED: &str = "prompt-changed";

pub async fn label(reader: &LocaleServiceClient, id: &str) -> composition_compat::Result<String> {
    text(reader, id, Arguments::new()).await
}

pub async fn generation(
    reader: &LocaleServiceClient,
    id: &str,
    generation: u64,
) -> composition_compat::Result<String> {
    text(
        reader,
        id,
        Arguments::from([("generation".into(), Argument::Text(generation.to_string()))]),
    )
    .await
}

async fn text(
    reader: &LocaleServiceClient,
    id: &str,
    arguments: Arguments,
) -> composition_compat::Result<String> {
    reader
        .format(Message {
            namespace: "ui".into(),
            id: id.into(),
            arguments,
        })
        .await?
        .map(|formatted| formatted.text)
        .map_err(|error| composition_compat::Error::Script(error.to_string()))
}
