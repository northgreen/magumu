//! 官方发布物发现：只读取真实可执行文件邻接清单，复用现有 ABI 代码租约。
//!
//! 此模块仅提供路径与摘要，装配及能力准入始终由宿主负责。
//! 调用者仍须经过既有组件装配、ConfigReader、权限准入与退役流程。
mod command;
mod component;
mod probes;
mod runtime;
pub use command::command;
pub use runtime::{RUNTIME_LOCK, RuntimeLease};
use serde::{Deserialize, Deserializer, de};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    fs::{File, OpenOptions},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

const MANIFEST: &str = "release-manifest.json";
const MAX_MANIFEST: u64 = 16 * 1024 * 1024;

/// 发现或加载官方模块的明确失败分类。
#[derive(Debug)]
pub enum Error {
    /// 实际可执行文件邻接目录没有官方发布清单。
    NotInstalled(PathBuf),
    /// 指定身份没有出现在该发布物的模块目录。
    ModuleNotDeclared(String),
    /// 已声明模块的文件缺失。
    ArtifactMissing(PathBuf),
    /// 安装器正在持有发布独占租约，拒绝启动新的宿主。
    BusyInstallation(PathBuf),
    /// 清单格式、路径、身份或版本违反发布合同。
    InvalidManifest(String),
    /// 发布文件的类型、权限或大小与清单存在差异。
    Integrity(PathBuf),
    /// 文件系统访问失败；保留原错误类型和路径。
    Io {
        /// 发生错误的受管路径。
        path: PathBuf,
        /// 原文件系统错误。
        source: io::Error,
    },
    /// 原生 ABI、契约或摘要校验失败，保留原兼容层错误。
    Abi(composition_compat::Error),
    /// 官方模块的真实业务探测或回收验证失败。
    ProbeFailure {
        /// 被探测的发布身份。
        module: String,
        /// 经过固定探测入口得到的错误分类。
        reason: String,
    },
}
impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInstalled(path) => {
                write!(formatter, "OfficialManifestMissing：{}", path.display(),)
            }
            Self::ModuleNotDeclared(name) => {
                write!(formatter, "OfficialModuleMissing：{name}")
            }
            Self::BusyInstallation(path) => {
                write!(
                    formatter,
                    "OfficialInstallationBusy：{}",
                    path.display()
                )
            }
            Self::ArtifactMissing(path) => {
                write!(formatter, "OfficialArtifactMissing：{}", path.display(),)
            }
            Self::InvalidManifest(reason) => {
                write!(formatter, "OfficialManifestInvalid：{reason}")
            }
            Self::Integrity(path) => {
                write!(
                    formatter,
                    "OfficialArtifactIntegrity：{}",
                    path.display(),
                )
            }
            Self::Io { path, source } => {
                write!(
                    formatter,
                    "OfficialArtifactIo：{}：{source}",
                    path.display()
                )
            }
            Self::Abi(error) => write!(formatter, "OfficialModuleAbi：{error}"),
            Self::ProbeFailure { module, reason } => {
                write!(formatter, "OfficialModuleProbe：{module}：{reason}")
            }
        }
    }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Abi(error) => Some(error),
            _ => None,
        }
    }
}

/// 一个可执行文件代次的冻结发布目录；永远沿该代次解析模块。
pub struct Installation {
    root: PathBuf,
    document: Manifest,
}
/// 已核对路径、类型、大小与权限的官方模块；加载时再核对不可变映像摘要。
#[derive(Clone, Debug)]
pub struct ModuleArtifact {
    name: String,
    role: String,
    path: PathBuf,
    sha256: String,
    interface: composition_compat::InterfaceId,
}
impl ModuleArtifact {
    /// 发布清单中的唯一模块身份。
    pub fn name(&self) -> &str {
        &self.name
    }
    /// 模块用途元数据；其值本身不会扩大装配权限。
    pub fn role(&self) -> &str {
        &self.role
    }
    /// 该宿主代次的绝对模块路径；来源始终是邻接发布目录。
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// 交给现有加载器的预期 SHA-256；须在 dlopen 之前验证。
    pub fn sha256(&self) -> &str {
        &self.sha256
    }
    /// 发布清单声明的固定接口身份；加载时保持精确 major。
    pub fn interface(&self) -> &composition_compat::InterfaceId {
        &self.interface
    }
    /// 复用稳定 ABI 加载器的隔离映像、排空与代码租约。
    ///
    /// # Safety
    /// 调用者必须信任本发布物的原生代码，并通过原宿主组件图进行能力准入。
    /// 清单摘要只证明发布内容一致，既非数字签名，也非原生代码沙箱。
    pub async unsafe fn open(
        &self,
    ) -> Result<composition_native::NativeLibrary, Error> {
        // SAFETY: 信任义务由调用者承担；摘要在加载器的不可变副本上核对。
        let library = unsafe {
            composition_native::NativeLibrary::open_isolated(
                &self.path,
                Some(&self.sha256),
            )
            .await
        }
        .map_err(Error::Abi)?;
        if library.contract().interface != self.interface {
            return Err(Error::Abi(
                composition_compat::Error::ContractMismatch(format!(
                    "官方模块 {} 需要 {}，实际为 {}",
                    self.name,
                    self.interface.key(),
                    library.contract().interface.key(),
                )),
            ));
        }
        Ok(library)
    }
}
impl Installation {
    /// 从操作系统报告的真实可执行文件发现发布物；无项目或环境变量后备。
    pub fn current() -> Result<Self, Error> {
        let executable =
            std::env::current_exe().map_err(|source| Error::Io {
                path: PathBuf::from("<current-exe>"),
                source,
            })?;
        Self::from_executable(executable)
    }
    /// 从调用者明确指定的可信可执行文件冻结发布目录。
    ///
    /// 本入口用于部署检查和隔离测试；运行时应使用 [`Self::current`]。
    /// 链接先解析到最终可执行文件，故升级后的 current 链接无法迁移旧实例。
    pub fn from_executable(
        executable: impl AsRef<Path>,
    ) -> Result<Self, Error> {
        let executable = executable.as_ref();
        let executable = std::fs::canonicalize(executable)
            .map_err(|source| io_error(executable, source))?;
        if !executable.is_file() {
            return Err(invalid("可信可执行文件须为常规文件"));
        }
        let root = executable
            .parent()
            .ok_or_else(|| invalid("可执行文件缺少邻接目录"))?
            .to_owned();
        let path = root.join(MANIFEST);
        let bytes = manifest_bytes(&path)?;
        let document: Manifest = serde_json::from_slice(&bytes)
            .map_err(|error| invalid(error.to_string()))?;
        document.validate()?;
        Ok(Self { root, document })
    }
    /// 真实宿主代次的发布根目录，既非工作目录，也非 current 链接。
    pub fn root(&self) -> &Path {
        &self.root
    }
    /// 列出清单身份；发现不会执行模块、准备工厂或授予权限。
    pub fn module_names(&self) -> impl Iterator<Item = &str> {
        self.document
            .modules
            .iter()
            .map(|module| module.name.as_str())
    }
    /// 定位一个官方模块；逐层拒绝链接并核对文件元数据。
    pub fn module(&self, name: &str) -> Result<ModuleArtifact, Error> {
        let module = self
            .document
            .modules
            .iter()
            .find(|module| module.name == name)
            .ok_or_else(|| Error::ModuleNotDeclared(name.into()))?;
        let entry = &self.document.files[&module.path];
        let mut path = self.root.clone();
        for part in Path::new(&module.path).components() {
            path.push(part);
            let metadata =
                std::fs::symlink_metadata(&path).map_err(|source| {
                    if source.kind() == io::ErrorKind::NotFound {
                        Error::ArtifactMissing(path.clone())
                    } else {
                        io_error(&path, source)
                    }
                })?;
            if metadata.file_type().is_symlink() {
                return Err(Error::Integrity(path));
            }
        }
        let metadata = std::fs::metadata(&path)
            .map_err(|source| io_error(&path, source))?;
        if !metadata.is_file() || metadata.len() != entry.size {
            return Err(Error::Integrity(path));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o7777 != entry.mode {
                return Err(Error::Integrity(path));
            }
        }
        Ok(ModuleArtifact {
            name: module.name.clone(),
            role: module.role.clone(),
            path,
            sha256: entry.sha256.clone(),
            interface: module.interface.clone(),
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: u32,
    #[serde(deserialize_with = "unique_files")]
    files: BTreeMap<String, FileEntry>,
    modules: Vec<ModuleEntry>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileEntry {
    sha256: String,
    size: u64,
    mode: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModuleEntry {
    name: String,
    role: String,
    path: String,
    interface: composition_compat::InterfaceId,
}
impl Manifest {
    fn validate(&self) -> Result<(), Error> {
        if self.format != 1
            || self.files.is_empty()
            || self.files.len() > 65_536
        {
            return Err(invalid("发布版本或文件数量无效"));
        }
        for (path, file) in &self.files {
            check_path(path)?;
            if file.mode & !0o777 != 0
                || file.sha256.len() != 64
                || !file.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err(invalid("文件权限或摘要格式无效"));
            }
        }
        let mut names = BTreeSet::new();
        if self.modules.len() > 128 {
            return Err(invalid("模块数量超过限制"));
        }
        for module in &self.modules {
            module
                .interface
                .validate()
                .map_err(|error| invalid(error.to_string()))?;
            if module.name.is_empty()
                || module.role.is_empty()
                || !names.insert(&module.name)
                || !self.files.contains_key(&module.path)
                || Path::new(&module.path).components().count() != 2
                || !module.path.starts_with("modules/")
            {
                return Err(invalid("模块身份、路径或文件声明无效"));
            }
        }
        Ok(())
    }
}
fn check_path(path: &str) -> Result<(), Error> {
    if path.is_empty()
        || path.contains('\\')
        || path.contains('\0')
        || path.split('/').any(|part| matches!(part, "" | "." | ".."))
        || !Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(invalid("发布路径须为规范相对路径"));
    }
    Ok(())
}
fn invalid(reason: impl Into<String>) -> Error {
    Error::InvalidManifest(reason.into())
}
fn io_error(path: &Path, source: io::Error) -> Error {
    Error::Io {
        path: path.into(),
        source,
    }
}
fn manifest_bytes(path: &Path) -> Result<Vec<u8>, Error> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file: File = options.open(path).map_err(|source| {
        if source.kind() == io::ErrorKind::NotFound {
            Error::NotInstalled(path.into())
        } else {
            io_error(path, source)
        }
    })?;
    let metadata = file.metadata().map_err(|source| io_error(path, source))?;
    if !metadata.is_file() || metadata.len() > MAX_MANIFEST {
        return Err(invalid("发布清单须为有界常规文件"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST + 1)
        .read_to_end(&mut bytes)
        .map_err(|source| io_error(path, source))?;
    if bytes.len() as u64 > MAX_MANIFEST {
        return Err(invalid("发布清单超过大小限制"));
    }
    Ok(bytes)
}
fn unique_files<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<String, FileEntry>, D::Error>
where
    D: Deserializer<'de>,
{
    struct Files;
    impl<'de> de::Visitor<'de> for Files {
        type Value = BTreeMap<String, FileEntry>;
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("具有唯一相对路径键的发布文件表")
        }
        fn visit_map<M>(self, mut map: M) -> Result<Self::Value, M::Error>
        where
            M: de::MapAccess<'de>,
        {
            let mut files = BTreeMap::new();
            while let Some((name, entry)) =
                map.next_entry::<String, FileEntry>()?
            {
                if files.insert(name.clone(), entry).is_some() {
                    return Err(de::Error::custom(format!(
                        "发布路径重复：{name}"
                    )));
                }
            }
            Ok(files)
        }
    }
    deserializer.deserialize_map(Files)
}
