//! 仅可信用户命令可读取或保存服务器声明；原始JSON止于此边缘。
use magumu_mcp_protocol::{
    Connection, ServerSettings, declaration::Declaration,
};
use magumu_run_controller::{Error, Result};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};

/// 读取有界常规文件，检查重复键、未知字段和组件Schema，再固定相对路径。
pub async fn load(path: String) -> Result<Declaration> {
    tokio::task::spawn_blocking(move || read(Path::new(&path)))
        .await
        .map_err(|_| Error::Io("MCP声明读取任务失败".into()))?
}
fn read(path: &Path) -> Result<Declaration> {
    let path = std::fs::canonicalize(path)?;
    let mut file = std::fs::File::open(&path)?;
    if !file.metadata()?.is_file() || file.metadata()?.len() > 2 * 1024 * 1024 {
        return Err(invalid());
    }
    let mut text = String::new();
    (&mut file)
        .take(2 * 1024 * 1024 + 1)
        .read_to_string(&mut text)?;
    if text.len() > 2 * 1024 * 1024 {
        return Err(invalid());
    }
    let value = crate::configuration::Config::parse_document(&text)?;
    composition_config::Definition::typed::<ServerSettings>("mcp_server")
        .and_then(|definition| definition.compile())
        .and_then(|definition| definition.validate(&value))
        .map_err(|_| invalid())?;
    let mut settings: ServerSettings =
        serde_json::from_value(value).map_err(|_| invalid())?;
    let base = path.parent().ok_or_else(invalid)?;
    if let Connection::Stdio(stdio) = &mut settings.connection {
        stdio.directory = absolute(base, &stdio.directory)?;
        if stdio.command.components().count() > 1 {
            stdio.command = absolute(base, &stdio.command)?;
        }
    }
    settings.try_into()
}
fn absolute(base: &Path, value: &Path) -> Result<PathBuf> {
    let path = if value.is_absolute() {
        value.to_path_buf()
    } else {
        base.join(value)
    };
    std::fs::canonicalize(path).map_err(Into::into)
}
/// 显式保存独立声明，0600且拒绝覆盖；文件只含凭据引用，绝无token。
pub async fn save(path: String, declaration: Declaration) -> Result<()> {
    tokio::task::spawn_blocking(move || {
        let settings: ServerSettings = declaration.into();
        let bytes = serde_json::to_vec_pretty(&settings)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path)?;
        let result = file.write_all(&bytes).and_then(|()| file.sync_all());
        if result.is_err() {
            let _ = std::fs::remove_file(&path);
        }
        result.map_err(Into::into)
    })
    .await
    .map_err(|_| Error::Io("MCP声明保存任务失败".into()))?
}
fn invalid() -> Error {
    Error::Configuration("MCP服务器声明无效".into())
}
