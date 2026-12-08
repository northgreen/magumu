//! 应用独立 state 知识库的路径装配，不拥有业务 Snapshot
//!
//! Git common-dir 或 JJ repo 决定共享仓库身份；配置路径不改变该身份
//! 后台维护由 agent::knowledge 显式启动，本模块只打开存储
pub mod commands;
use crate::sources::UserDirectories;
use magumu_run_controller::{knowledge::KnowledgeRuntime, *};
use sha2::{Digest, Sha256};
use std::path::Path;

/// 按 workspace 的仓库身份打开 KnowledgeRuntime
///
/// memory 使用内存 SQLite；否则创建私有状态目录并使用仓库摘要命名数据库
/// 路径、目录或数据库错误直接返回；不迁移 Journal 或启动后台任务
pub fn open(
    directories: &UserDirectories,
    workspace: &Path,
    memory: bool,
) -> Result<KnowledgeRuntime> {
    let root = workspace_root(workspace)?;
    let repository = repository_root(&root)?;
    let digest = Sha256::digest(repository.as_os_str().as_encoded_bytes());
    let repository = format!("{digest:x}");
    let project = magumu_knowledge::ProjectIdentity {
        repository: repository.clone(),
        scope: "repository".into(),
    };
    let path = if memory {
        ":memory:".into()
    } else {
        directories.create_state()?;
        let directory = directories.state.join("knowledge");
        crate::sources::files::create_private_directory(&directory)?;
        directory.join(format!("{repository}.sqlite3"))
    };
    KnowledgeRuntime::open(&path, project)
}
fn repository_root(root: &Path) -> Result<std::path::PathBuf> {
    // Git common-dir会跨linked worktree稳定；不使用工作树路径当共享仓库身份。
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output();
    if let Ok(output) = output
        && output.status.success()
    {
        return Ok(repository_path(output.stdout)?.canonicalize()?);
    }
    for ancestor in root.ancestors() {
        let repository = ancestor.join(".jj/repo");
        if repository.exists() {
            if repository.is_file() {
                let metadata = std::fs::metadata(&repository)?;
                if metadata.len() > 4096 {
                    return Err(Error::Configuration(
                        "JJ仓库指针超过4096字节".into(),
                    ));
                }
                let target = repository_path(std::fs::read(&repository)?)?;
                return Ok(repository
                    .parent()
                    .unwrap()
                    .join(target)
                    .canonicalize()?);
            }
            return Ok(repository.canonicalize()?);
        }
    }
    Ok(root.to_path_buf())
}
fn repository_path(mut bytes: Vec<u8>) -> Result<std::path::PathBuf> {
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Ok(std::ffi::OsString::from_vec(bytes).into())
    }
    #[cfg(not(unix))]
    {
        let text = String::from_utf8(bytes)
            .map_err(|_| Error::Configuration("仓库指针不是UTF-8".into()))?;
        Ok(text.into())
    }
}
