//! 有界、严格 UTF-8 的常规文件读取；不输出可能含密钥的正文。
//!
//! 宿主传入批准根，本模块只检查路径/字节/元数据；不缓存配置或授予信任
//! 每文件预算来自统一 FILE_LIMIT，累计指令预算由 InstructionLoader 管理
use magumu_session_api::{
    WorkspaceDiagnostic, WorkspaceFailure, WorkspaceOperation,
};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

/// 来源读取/发布结果；错误只携带分类与路径，不携带正文
pub type SourceResult<T> = Result<T, SourceError>;
#[derive(Clone, Debug, PartialEq, Eq, composition_compat::ComponentValue)]
#[component_value(name = "app.source_error_kind", version = 2)]
/// 配置和指令边界的显式错误分类，稳定用于来源服务 DTO
pub enum SourceErrorKind {
    /// 可选来源不存在；是否忽略由上层决定
    Missing,
    /// 文件系统读取或元数据操作失败
    Io,
    /// 系统拒绝读取来源或其元数据。
    PermissionDenied,
    /// 来源不是常规文件
    NotRegularFile,
    /// 规范路径越过宿主批准根
    OutsideTrustedRoot,
    /// 文件、累计正文或作用域数量超过预算
    TooLarge,
    /// 文件不是 UTF-8 或路径不能无损表示
    InvalidEncoding,
    /// JSON 语法或重复键检查失败
    InvalidJson,
    /// 配置字段、版本或语义校验失败
    InvalidConfig,
    /// 用户配置已移除文件版本字段。
    RemovedConfigVersion,
    /// Provider协议major由实际发布服务唯一解析。
    RemovedAdapterVersion,
    /// 工作区边界、平台目录或代次无效
    InvalidScope,
    /// Agent 作用域的路径故障。
    Workspace {
        /// 产生故障的操作。
        operation: WorkspaceOperation,
        /// 路径不可用的原因。
        reason: WorkspaceFailure,
    },
    /// 符号链接无法解析
    BrokenSymlink,
    /// 同一打开文件的长度或修改时间在读取期间变化
    ChangedDuringRead,
    /// YAML 元数据缺失、类型、重复键或位置声明无效。
    InvalidFrontmatter,
    /// 显式使用引用了旧技能目录代次。
    StaleSkill,
    /// 技能元数据或规范路径与已冻结条目发生变化。
    SkillChanged,
    /// 同一逻辑入口同时发现多个格式文件。
    AmbiguousFormat,
    /// 外置Reader组件已退役或调用失败。
    ReaderUnavailable,
    /// Reader返回的身份或原文切片违反固定契约。
    InvalidReader,
    /// Reader明确拒绝当前格式。
    UnsupportedFormat,
}
#[derive(Clone, Debug, PartialEq, Eq)]
/// 可安全展示的来源错误；不保存底层可能包含正文的解析错误
pub struct SourceError {
    /// 供宿主分支处理的分类
    pub kind: SourceErrorKind,
    /// 失败来源或边界的路径
    pub path: PathBuf,
    /// 配置文本错误的原位置及固定原因；文件系统错误为空。
    pub diagnostic: Option<composition_config::DocumentError>,
}
impl SourceError {
    pub(super) fn new(kind: SourceErrorKind, path: &Path) -> Self {
        Self {
            kind,
            path: path.into(),
            diagnostic: None,
        }
    }
    pub(super) fn workspace(
        path: &Path,
        operation: WorkspaceOperation,
        reason: WorkspaceFailure,
    ) -> Self {
        Self::new(SourceErrorKind::Workspace { operation, reason }, path)
    }

    pub(super) fn workspace_io(
        path: &Path,
        operation: WorkspaceOperation,
        error: std::io::Error,
    ) -> Self {
        use std::io::ErrorKind;
        let reason = match error.kind() {
            ErrorKind::NotFound => WorkspaceFailure::Missing,
            ErrorKind::NotADirectory => WorkspaceFailure::NotDirectory,
            ErrorKind::PermissionDenied => WorkspaceFailure::PermissionDenied,
            _ => WorkspaceFailure::Io,
        };
        Self::workspace(path, operation, reason)
    }

    pub(super) fn document(
        kind: SourceErrorKind,
        path: &Path,
        diagnostic: composition_config::DocumentError,
    ) -> Self {
        Self {
            kind,
            path: path.into(),
            diagnostic: Some(diagnostic),
        }
    }
}
impl SourceErrorKind {
    pub(super) fn workspace_diagnostic(
        &self,
        path: String,
    ) -> Option<WorkspaceDiagnostic> {
        let Self::Workspace { operation, reason } = *self else {
            return None;
        };
        Some(WorkspaceDiagnostic {
            path,
            reason,
            operation,
        })
    }
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(diagnostic) = &self.diagnostic {
            return write!(f, "{}:{diagnostic}", self.path.display());
        }
        if let Some(diagnostic) = self
            .kind
            .workspace_diagnostic(self.path.display().to_string())
        {
            return std::fmt::Display::fmt(&diagnostic, f);
        }
        match self.kind {
            SourceErrorKind::RemovedConfigVersion => {
                return write!(
                    f,
                    "请删除配置根字段 version: {}",
                    self.path.display()
                );
            }
            SourceErrorKind::RemovedAdapterVersion => {
                return write!(
                    f,
                    "请删除Provider字段 adapter_version: {}",
                    self.path.display()
                );
            }
            _ => {}
        }
        write!(f, "来源错误 {:?}: {}", self.kind, self.path.display())
    }
}
impl std::error::Error for SourceError {}
impl From<SourceError> for magumu_run_controller::Error {
    fn from(error: SourceError) -> Self {
        super::service::SourceFailure::from(error).into_agent_error()
    }
}
fn io_error(path: &Path, error: std::io::Error) -> SourceError {
    use std::io::ErrorKind;
    let kind = match error.kind() {
        ErrorKind::NotFound => SourceErrorKind::Missing,
        ErrorKind::PermissionDenied => SourceErrorKind::PermissionDenied,
        _ => SourceErrorKind::Io,
    };
    SourceError::new(kind, path)
}
/// `root` 是宿主已批准的边界。符号链接只能留在该边界内。
/// 此合作式边界不声称抵御恶意进程同时改写目录的 TOCTOU 攻击。
pub(super) fn read_text(
    path: &Path,
    root: &Path,
) -> SourceResult<(String, PathBuf)> {
    let (text, canonical) = read_raw_text(path, root)?;
    Ok((
        text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned(),
        canonical,
    ))
}
/// 配置保留 BOM 和全部原始换行，以便报告真实字节位置。
pub(crate) fn read_explicit_configuration(path: &Path) -> SourceResult<String> {
    let root = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    read_raw_text(path, root).map(|(text, _)| text)
}
/// 受信配置来源读取，保留原始文本坐标。
pub(super) fn read_raw_text(
    path: &Path,
    root: &Path,
) -> SourceResult<(String, PathBuf)> {
    let canonical = trusted_path(path, root)?;
    let bytes = read_bounded(&canonical)?;
    let text = String::from_utf8(bytes).map_err(|error| {
        let offset = error.utf8_error().valid_up_to();
        let prefix = std::str::from_utf8(&error.as_bytes()[..offset])
            .expect("valid prefix");
        SourceError::document(
            SourceErrorKind::InvalidEncoding,
            path,
            composition_config::DocumentError {
                pointer: String::new(),
                reason: "invalid UTF-8".into(),
                position: composition_config::Position::after(prefix),
            },
        )
    })?;
    Ok((text, canonical))
}
pub(super) fn trusted_path(path: &Path, root: &Path) -> SourceResult<PathBuf> {
    if path.to_str().is_none() || root.to_str().is_none() {
        return Err(SourceError::new(SourceErrorKind::InvalidEncoding, path));
    }
    let canonical = path.canonicalize().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound
            && path
                .symlink_metadata()
                .is_ok_and(|m| m.file_type().is_symlink())
        {
            SourceError::new(SourceErrorKind::BrokenSymlink, path)
        } else {
            io_error(path, e)
        }
    })?;
    let root = root.canonicalize().map_err(|e| io_error(root, e))?;
    if canonical.to_str().is_none() || root.to_str().is_none() {
        return Err(SourceError::new(SourceErrorKind::InvalidEncoding, path));
    }
    if !canonical.starts_with(root) {
        return Err(SourceError::new(
            SourceErrorKind::OutsideTrustedRoot,
            path,
        ));
    }
    Ok(canonical)
}
fn check_metadata(
    path: &Path,
    metadata: &std::fs::Metadata,
) -> SourceResult<()> {
    if !metadata.is_file() {
        return Err(SourceError::new(SourceErrorKind::NotRegularFile, path));
    }
    if metadata.len() > super::FILE_LIMIT as u64 {
        return Err(SourceError::new(SourceErrorKind::TooLarge, path));
    }
    Ok(())
}
fn read_bounded(path: &Path) -> SourceResult<Vec<u8>> {
    let metadata = std::fs::metadata(path).map_err(|e| io_error(path, e))?;
    check_metadata(path, &metadata)?;
    let mut bytes = Vec::new();
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path).map_err(|e| io_error(path, e))?;
    let before = file.metadata().map_err(|e| io_error(path, e))?;
    check_metadata(path, &before)?;
    (&file)
        .take(super::FILE_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| io_error(path, e))?;
    if bytes.len() > super::FILE_LIMIT {
        return Err(SourceError::new(SourceErrorKind::TooLarge, path));
    }
    let after = file.metadata().map_err(|e| io_error(path, e))?;
    if before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
    {
        return Err(SourceError::new(SourceErrorKind::ChangedDuringRead, path));
    }
    Ok(bytes)
}

/// 外置Reader只取得16KiB授权前缀，后续正文留到显式使用。
pub(super) fn read_prefix(
    path: &Path,
    root: &Path,
) -> SourceResult<(String, PathBuf)> {
    let canonical = trusted_path(path, root)?;
    let before =
        std::fs::metadata(&canonical).map_err(|e| io_error(path, e))?;
    check_metadata(path, &before)?;
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(&canonical).map_err(|e| io_error(path, e))?;
    let before = file.metadata().map_err(|e| io_error(path, e))?;
    check_metadata(path, &before)?;
    let mut bytes = Vec::new();
    (&file)
        .take(16 * 1024)
        .read_to_end(&mut bytes)
        .map_err(|e| io_error(path, e))?;
    let after = file.metadata().map_err(|e| io_error(path, e))?;
    if before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
    {
        return Err(SourceError::new(SourceErrorKind::ChangedDuringRead, path));
    }
    let end = match std::str::from_utf8(&bytes) {
        Ok(_) => bytes.len(),
        Err(error)
            if error.error_len().is_none() && bytes.len() == 16 * 1024 =>
        {
            error.valid_up_to()
        }
        Err(_) => {
            return Err(SourceError::new(
                SourceErrorKind::InvalidEncoding,
                path,
            ));
        }
    };
    let text = std::str::from_utf8(&bytes[..end]).map_err(|_| {
        SourceError::new(SourceErrorKind::InvalidEncoding, path)
    })?;
    Ok((
        text.strip_prefix('\u{feff}').unwrap_or(text).into(),
        canonical,
    ))
}

/// 只限制新建目录，不 chmod 用户原有目录；Windows 继承当前用户目录 ACL。
/// 返回创建过程中的 I/O 错误，不删除已创建的父目录
pub fn create_private_directory(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}
