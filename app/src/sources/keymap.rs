//! Keymap 只从显式路径或平台用户配置目录读取，项目目录无隐式入口。
use super::{SourceErrorKind, UserDirectories, files, selection};
use magumu_run_controller::{Error, Result};
use std::path::Path;

/// 显式选择优先；标准目录缺失时使用内置默认，现存坏文件保留错误。
pub fn load_keymap(
    explicit: Option<&Path>,
    directories: &UserDirectories,
) -> Result<magumu_tui::Bindings> {
    let path = match explicit {
        Some(path) => path.to_owned(),
        None => selection::standard(&directories.config, "keys")?,
    };
    let root = if explicit.is_some() {
        path.parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
    } else {
        &directories.config
    };
    let (text, _) = match files::read_raw_text(&path, root) {
        Ok(source) => source,
        Err(error)
            if explicit.is_none() && error.kind == SourceErrorKind::Missing =>
        {
            return Ok(magumu_tui::Bindings::default());
        }
        Err(error) => return Err(error.into()),
    };
    crate::configuration::parse_keymap(&text).map_err(|error| {
        Error::Configuration(format!("{}: {error}", path.display()))
    })
}
