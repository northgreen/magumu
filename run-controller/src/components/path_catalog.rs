//! 有预算的只读路径目录；只返回路径元数据，正文读取与符号链接跟随由调用方另行处理
use crate::{Application, Error, Result, protocol::PathValue};
use composition_compat::component_interface;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
/// 宿主显式授予的路径候选接口，普通扩展不自动获得此能力
pub const INTERFACE: &str = "agent.path_catalog/v1";
/// 目录读取请求；base解释保持调用命令原有语义
#[derive(Clone, composition_compat::ComponentValue)]
#[component_value(name = "agent.path_catalog.query", version = 1)]
pub struct Query {
    /// 真实路径基准，不从当前输入隐式猜测
    pub base: PathValue,
    /// 光标前的已解码路径
    pub prefix: String,
    /// 工作区附件必须禁止逃逸；cwd管理路径保留绝对路径语义
    pub confined: bool,
    /// 只提供目录
    pub directories: bool,
    /// 非目录的可选扩展名过滤
    pub extensions: Vec<String>,
}
/// 一个可插入的完整路径值，不携带文件正文
#[derive(Clone, Debug, PartialEq, Eq, composition_compat::ComponentValue)]
#[component_value(name = "agent.path_catalog.entry", version = 1)]
pub struct Entry {
    /// 保留用户所用相对/绝对路径形式，目录附分隔符
    pub value: String,
    /// 目录接受后不追加空格，允许继续补子项
    pub directory: bool,
}
/// 有界目录结果；截断时界面应提示缩小前缀
#[derive(Clone, composition_compat::ComponentValue)]
#[component_value(name = "agent.path_catalog.page", version = 1)]
pub struct Page {
    /// 最多100项且累计不超过64KiB
    pub entries: Vec<Entry>,
    /// 扫描遇到数量、字节或时间预算
    pub truncated: bool,
}
#[derive(composition_host::Component)]
/// 只读目录提供者，磁盘扫描在计算池执行
pub struct PathCatalog {}
#[component_interface(namespace = "agent", name = "path_catalog", version = 1)]
impl PathCatalog {
    /// 有预算地扫描一个父目录；返回错误不会读取文件正文
    pub async fn list(
        &self,
        query: Query,
    ) -> composition_compat::Result<Result<Page>> {
        Ok(tokio::task::spawn_blocking(move || scan(query))
            .await
            .map_err(|_| Error::Io("路径扫描任务失败".into()))
            .and_then(|result| result))
    }
}
/// 安装只读目录服务；安装本身不读文件或创建额外运行时
pub async fn install(application: &Application) -> Result<()> {
    application
        .install::<PathCatalog>(PathCatalogInputs {})
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?;
    Ok(())
}
fn scan(query: Query) -> Result<Page> {
    let base: PathBuf =
        query
            .base
            .try_into()
            .map_err(|e: composition_compat::Error| {
                Error::Protocol(e.to_string())
            })?;
    if query.prefix.len() > 4096 || query.extensions.len() > 32 {
        return Err(Error::InvalidArguments("路径候选请求超限".into()));
    }
    let relative = std::path::Path::new(&query.prefix);
    let parent = if query.prefix.ends_with(std::path::MAIN_SEPARATOR) {
        relative
    } else {
        relative
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(std::path::Path::new("."))
    };
    let name = if query.prefix.ends_with(std::path::MAIN_SEPARATOR) {
        ""
    } else {
        relative.file_name().and_then(|v| v.to_str()).unwrap_or("")
    };
    let path = if query.confined {
        crate::resolve(&base, &parent.to_string_lossy(), false)?
    } else {
        base.join(parent)
    };
    let start = Instant::now();
    let mut page = Page {
        entries: vec![],
        truncated: false,
    };
    let mut bytes = 0;
    for (index, entry) in std::fs::read_dir(path)?.enumerate() {
        if index >= 4096
            || start.elapsed() > Duration::from_millis(25)
            || page.entries.len() >= 100
            || bytes >= 65536
        {
            page.truncated = true;
            break;
        }
        let entry = entry?;
        let Some(file_name) = entry.file_name().to_str().map(str::to_owned)
        else {
            continue;
        };
        if !file_name.starts_with(name)
            || file_name.chars().any(char::is_control)
        {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_symlink()
            || (!kind.is_dir() && !kind.is_file())
            || (query.directories && !kind.is_dir())
        {
            continue;
        }
        if !kind.is_dir()
            && !query.extensions.is_empty()
            && !entry
                .path()
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|s| {
                    query.extensions.iter().any(|extension| extension == s)
                })
        {
            continue;
        }
        let mut value = if parent == std::path::Path::new(".") {
            file_name
        } else {
            parent.join(file_name).to_string_lossy().into_owned()
        };
        if kind.is_dir() {
            value.push(std::path::MAIN_SEPARATOR);
        }
        bytes += value.len();
        if bytes > 65536 {
            page.truncated = true;
            break;
        }
        page.entries.push(Entry {
            value,
            directory: kind.is_dir(),
        });
    }
    page.entries.sort_by(|a, b| a.value.cmp(&b.value));
    Ok(page)
}
