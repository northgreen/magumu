//! 项目信任绑定目录身份与来源快照；批准记录仅在成功关闭后原子提交。
use super::ProjectScope;
use magumu_run_controller::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

mod snapshot;
use snapshot::capture;
#[cfg(test)]
mod tests;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Baseline {
    root: PathBuf,
    workspace: PathBuf,
    identity: String,
    sources: BTreeMap<PathBuf, String>,
}

/// 启动审批快照；绑定配置、引用来源及工作树身份。
#[derive(Clone)]
pub struct Review {
    baseline: Baseline,
    assembly_sources: BTreeMap<PathBuf, String>,
    path: PathBuf,
    epoch: Vec<u8>,
    record_identity: Option<String>,
    persistent: bool,
    /// 已保存的批准与当前快照完全一致。
    pub remembered: bool,
    /// 待审查的新增、修改或删除来源。
    pub changes: Vec<String>,
}

impl Review {
    /// 区分进程内批准和依赖持久批准的启动装配租约。
    pub fn bind_persistent(&mut self, persistent: bool) {
        self.persistent = persistent;
    }

    /// 显式撤销当前工作树的持久批准，其他作用域保持原状。
    pub fn revoke(&self) -> Result<()> {
        let _lock = self.lock()?;
        let parent = self.path.parent().expect("trust parent");
        let marker = tempfile::NamedTempFile::new_in(parent)?;
        let generation = marker.path().as_os_str().as_encoded_bytes();
        fs::write(marker.path(), generation)?;
        marker.as_file().sync_all()?;
        marker
            .persist(self.path.with_extension("epoch"))
            .map_err(|error| Error::Io(error.error.to_string()))?;
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// 只读取来源字节及文件身份，保持项目代码静止。
    pub fn inspect(project: &ProjectScope, state: &Path) -> Result<Self> {
        let (baseline, assembly_sources) = capture(project)?;
        let key = hex(project.workspace.as_os_str().as_encoded_bytes());
        let path = state.join("project-trust").join(format!("{key}.json"));
        let epoch = read_epoch(&path)?;
        let record_identity = record_identity(&path)?;
        let previous = read_baseline(&path)?;
        let remembered = previous.as_ref() == Some(&baseline);
        let changes = baseline.changes(previous.as_ref());
        Ok(Self {
            baseline,
            assembly_sources,
            path,
            remembered,
            changes,
            epoch,
            record_identity,
            persistent: false,
        })
    }

    /// 启动装配前后复核，防止审查窗口内替换来源。
    pub fn verify(&self, project: &ProjectScope) -> Result<()> {
        if project.root != self.baseline.root
            || project.workspace != self.baseline.workspace
        {
            return Err(Error::Configuration("信任租约作用域已变化".into()));
        }
        if self.persistent {
            self.verify_lease()?;
        }
        let (baseline, assembly_sources) = capture(project)?;
        if baseline != self.baseline
            || assembly_sources != self.assembly_sources
        {
            return Err(Error::Configuration(
                "项目身份或来源在审查后发生变化；请重新启动审查".into(),
            ));
        }
        Ok(())
    }

    /// 同目录临时文件、同步及原子替换；失败保留原批准记录。
    pub fn remember(&self, project: &ProjectScope) -> Result<()> {
        let _lock = self.lock()?;
        self.verify_lease()?;
        self.verify(project)?;
        if self.remembered {
            return Ok(());
        }
        let parent = self.path.parent().expect("trust parent");
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
        }
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(
            &serde_json::to_vec(&self.baseline)
                .map_err(|e| Error::Configuration(e.to_string()))?,
        )?;
        temporary.as_file().sync_all()?;
        temporary
            .persist(&self.path)
            .map_err(|e| Error::Io(e.error.to_string()))?;
        fs::File::open(parent)?.sync_all()?;
        Ok(())
    }

    fn verify_lease(&self) -> Result<()> {
        if read_epoch(&self.path)? != self.epoch
            || record_identity(&self.path)? != self.record_identity
        {
            return Err(Error::Configuration(
                "项目信任批准已被撤销或替换；请重新启动审查".into(),
            ));
        }
        Ok(())
    }

    fn lock(&self) -> Result<fs::File> {
        let parent = self.path.parent().expect("trust parent");
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
        }
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.path.with_extension("lock"))?;
        file.lock()?;
        Ok(file)
    }
}

impl Baseline {
    fn changes(&self, previous: Option<&Self>) -> Vec<String> {
        let mut changes = Vec::new();
        if previous.is_some_and(|old| old.identity != self.identity) {
            changes.push("项目目录身份已替换：重新审查所有来源".into());
        }
        for (path, digest) in &self.sources {
            if previous.and_then(|old| old.sources.get(path)) != Some(digest) {
                changes
                    .push(format!("新增或变化：{} [{digest}]", path.display()));
            }
        }
        if let Some(old) = previous {
            for path in old.sources.keys() {
                if !self.sources.contains_key(path) {
                    changes.push(format!("已移除：{}", path.display()));
                }
            }
        }
        changes
    }
}

fn read_baseline(path: &Path) -> Result<Option<Baseline>> {
    match read_limited(path, 1024 * 1024) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| {
            Error::Configuration(format!(
                "信任记录损坏 {}：{e}；移除此记录后可重新审查",
                path.display(),
            ))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn read_epoch(path: &Path) -> Result<Vec<u8>> {
    match read_limited(&path.with_extension("epoch"), 4096) {
        Ok(bytes) => Ok(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(Vec::new())
        }
        Err(error) => Err(error.into()),
    }
}

fn record_identity(path: &Path) -> Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(Some(metadata_stamp(path)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn read_limited(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "信任状态文件超出读取预算",
        ));
    }
    Ok(bytes)
}

fn metadata_stamp(path: &Path) -> Result<String> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok("missing".into());
        }
        Err(error) => return Err(error.into()),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(format!(
            "{}:{}:{}:{}:{}:{}:{}:{}",
            metadata.dev(),
            metadata.ino(),
            metadata.len(),
            metadata.mtime(),
            metadata.mtime_nsec(),
            metadata.ctime(),
            metadata.ctime_nsec(),
            metadata.mode(),
        ))
    }
    #[cfg(not(unix))]
    {
        Ok(format!(
            "{:?}:{:?}:{}:{:?}",
            metadata.created()?,
            metadata.modified()?,
            metadata.len(),
            metadata.file_type(),
        ))
    }
}

fn file_identity(path: &Path) -> Result<String> {
    let metadata = fs::metadata(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(format!("{}:{};", metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    {
        Ok(format!("{:?};", metadata.created()?))
    }
}

fn hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
