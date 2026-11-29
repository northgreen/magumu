//! Preset presentation messages; template bodies are never translated.
pub const DIRECTORY_TITLE: &str = "预设提示词";
pub const COMMAND_DESCRIPTION: &str = "列出、查看、重载及显式使用预设提示词";
pub const METADATA_SHOWN: &str = "提示词元数据已显示";
pub const DIRECTORY_CHANGED: &str = "提示词目录已重载";
pub fn reloaded(generation: u64) -> String {
    format!("提示词目录已重载 generation={generation}")
}
pub fn heading(generation: u64) -> String {
    format!("预设提示词 generation={generation}")
}
