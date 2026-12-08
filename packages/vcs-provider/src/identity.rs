//! 持久实例身份：目标目录与实际 VCS 管理目录共同绑定。
//!
//! 此核验阻止顺序路径替换；外部进程仍可在核验后竞态改名，
//! 这里没有跨进程文件系统隔离或原子 compare-and-delete 保证。
use super::*;
use composition_compat::path::PathValue;
use serde::{Deserialize, Serialize};

/// 文件系统对象身份；Unix 为设备/inode，Windows 为卷/文件索引。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FileIdentity {
    volume: u64,
    index: u64,
    creation: Creation,
}

/// 可用时绑定文件系统出生时间，进一步防止已删除 inode 的号码复用。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Creation {
    Known { seconds: u64, nanos: u32 },
    Unavailable,
}

fn creation(metadata: &std::fs::Metadata) -> Creation {
    let Some(time) = metadata
        .created()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
    else {
        return Creation::Unavailable;
    };
    Creation::Known {
        seconds: time.as_secs(),
        nanos: time.subsec_nanos(),
    }
}

#[cfg(unix)]
pub(super) fn file_identity(path: &Path) -> Result<FileIdentity> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::symlink_metadata(path).map_err(command::io)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(Failure::NotManaged);
    }
    Ok(FileIdentity {
        volume: metadata.dev(),
        index: metadata.ino(),
        creation: creation(&metadata),
    })
}

#[cfg(windows)]
#[path = "identity_windows.rs"]
mod windows;
#[cfg(windows)]
pub(super) use windows::file_identity;

/// 路径值及管理目录本身都须保持；公共 store 仅是额外边界。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Identity {
    pub(super) directory: FileIdentity,
    #[serde(with = "super::path_json")]
    admin: PathValue,
    admin_directory: FileIdentity,
}

impl Identity {
    /// JJ forget 后名字已消失，删除目录前仍重新核对文件系统实例。
    pub(super) fn verify_filesystem(&self, path: &Path) -> Result<()> {
        let admin = native_path(&self.admin)?;
        if file_identity(path).map_err(|_| Failure::NotManaged)?
            != self.directory
            || file_identity(&admin).map_err(|_| Failure::NotManaged)?
                != self.admin_directory
        {
            return Err(Failure::NotManaged);
        }
        Ok(())
    }
}

impl ProcessRepository {
    pub(super) async fn capture_identity(
        &self,
        workspace: &Workspace,
    ) -> Result<Identity> {
        let path = native_path(&workspace.path)?;
        if path.canonicalize().map_err(command::io)? != path
            || path == self.root
            || repository_store(&path, self.kind).await?
                != self.registry.store()
        {
            return Err(Failure::NotManaged);
        }
        let admin = if self.kind == Kind::Git {
            path.join(metadata_path(&path.join(".git"), b"gitdir: ")?)
        } else {
            self.verify_jj_destination(workspace, &path).await?;
            path.join(".jj/working_copy")
        }
        .canonicalize()
        .map_err(command::io)?;
        Ok(Identity {
            directory: file_identity(&path)?,
            admin_directory: file_identity(&admin)?,
            admin: admin.into(),
        })
    }

    async fn verify_jj_destination(
        &self,
        workspace: &Workspace,
        path: &Path,
    ) -> Result<()> {
        let cancel = CancellationToken::new();
        let output = run(
            &self.root,
            self.kind,
            ["workspace", "root", "--name", &workspace.name],
            &cancel,
        )
        .await?;
        let registered = output_path(&output)?;
        if registered != path {
            return Err(Failure::NotManaged);
        }
        Ok(())
    }
}

pub(super) fn native_path(path: &PathValue) -> Result<PathBuf> {
    path.clone().try_into().map_err(|_| Failure::InvalidPath)
}

/// 机器路径输出只剥离一个行终止符；Unix 路径按原始字节解释。
pub(super) fn output_path(output: &[u8]) -> Result<PathBuf> {
    let bytes = output.strip_suffix(b"\n").unwrap_or(output);
    #[cfg(windows)]
    let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
    raw_path(bytes)
}

/// NUL 分隔的文件路径没有行终止符，保留名字末尾的换行。
pub(super) fn raw_path(bytes: &[u8]) -> Result<PathBuf> {
    if bytes.is_empty() || bytes.contains(&0) {
        return Err(Failure::InvalidOutput);
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Ok(std::ffi::OsString::from_vec(bytes.to_vec()).into())
    }
    #[cfg(windows)]
    {
        Ok(PathBuf::from(text(bytes)?))
    }
}
