//! 标准 JSONC/JSON 候选选择；文件存在性与文件有效性分别处理。
use super::{SourceError, SourceErrorKind, SourceResult};
use std::path::{Path, PathBuf};

/// 选择唯一标准文件，缺失返回 JSONC 探测路径，双文件报明确歧义。
/// symlink_metadata 将损坏链接计为存在，随后由可信读取报告具体失败。
pub(super) fn standard(directory: &Path, stem: &str) -> SourceResult<PathBuf> {
    let jsonc = directory.join(format!("{stem}.jsonc"));
    let json = directory.join(format!("{stem}.json"));
    match (exists(&jsonc)?, exists(&json)?) {
        (true, true) => Err(SourceError::document(
            SourceErrorKind::InvalidConfig,
            directory,
            composition_config::DocumentError {
                pointer: String::new(),
                position: composition_config::Position {
                    offset: 0,
                    line: 1,
                    column: 1,
                },
                reason: format!("ambiguous {stem}.jsonc / {stem}.json"),
            },
        )),
        (false, true) => Ok(json),
        _ => Ok(jsonc),
    }
}
fn exists(path: &Path) -> SourceResult<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(SourceError::new(SourceErrorKind::Io, path)),
    }
}
