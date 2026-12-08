//! 预设的界面消息；模板正文和元数据原文始终留在数据路径。
use magumu_i18n::{Argument, Arguments, Message};
use magumu_tui::localization::LocaleServiceClient;

/// 预设目录窗口标题的消息身份。
pub const DIRECTORY_TITLE: &str = "prompt-title";
/// 预设管理命令的说明身份。
pub const COMMAND_DESCRIPTION: &str = "command-prompt";
/// 元数据已显示的通知身份。
pub const METADATA_SHOWN: &str = "prompt-shown";
/// 旧代次调用已失效的通知身份。
pub const DIRECTORY_CHANGED: &str = "prompt-changed";

/// 从现有本地化服务读取无参数显示文案。
pub async fn label(
    reader: &LocaleServiceClient,
    id: &str,
) -> composition_compat::Result<String> {
    text(reader, id, Arguments::new()).await
}

/// 将64位代次作为文字参数，避免格式化时丢失身份精度。
pub async fn generation(
    reader: &LocaleServiceClient,
    id: &str,
    generation: u64,
) -> composition_compat::Result<String> {
    text(
        reader,
        id,
        Arguments::from([(
            "generation".into(),
            Argument::Text(generation.to_string()),
        )]),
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
