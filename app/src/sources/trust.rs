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

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Baseline {
    root: PathBuf,
    workspace: PathBuf,
    identity: String,
    sources: BTreeMap<PathBuf, String>,
}

#[derive(Clone, PartialEq, Eq)]
struct DirectoryIdentity {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(not(unix))]
    created: std::time::SystemTime,
}

impl DirectoryIdentity {
    fn from_metadata(metadata: &fs::Metadata) -> Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Ok(Self {
                device: metadata.dev(),
                inode: metadata.ino(),
            })
        }
        #[cfg(not(unix))]
        {
            Ok(Self {
                created: metadata.created()?,
            })
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Watch {
    Absent,
    Content(String),
    Directory(DirectoryIdentity),
}

impl Watch {
    fn capture(path: &Path, identity_only_directory: bool) -> Result<Self> {
        let metadata = match fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::Absent);
            }
            Err(error) => return Err(error.into()),
        };
        if identity_only_directory && metadata.is_dir() {
            return Ok(Self::Directory(DirectoryIdentity::from_metadata(
                &metadata,
            )?));
        }
        Ok(Self::Content(metadata_stamp(path)?))
    }

    fn unchanged(&self, path: &Path) -> Result<bool> {
        Ok(*self == Self::capture(path, matches!(self, Self::Directory(_)))?)
    }
}

/// 当前审批快照；任何内容变化均需重新确认。
#[derive(Clone)]
pub struct Review {
    baseline: Baseline,
    watched: BTreeMap<PathBuf, Watch>,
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
    /// 区分进程内批准和依赖持久批准的执行租约。
    pub fn bind_persistent(&mut self, persistent: bool) {
        self.persistent = persistent;
    }
    /// 在计算池复核来源，发现变化后交组合根沿关闭路径撤权。
    pub async fn changed(&self, project: &ProjectScope) -> Error {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let review = self.clone();
            let project = project.clone();
            match tokio::task::spawn_blocking(move || review.verify(&project))
                .await
            {
                Ok(Ok(())) => {}
                Ok(Err(error)) => return error,
                Err(error) => {
                    return Error::Protocol(format!(
                        "项目信任复核任务失败：{error}"
                    ));
                }
            }
        }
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
        let (baseline, watched) = capture(project)?;
        let key = hex(project.workspace.as_os_str().as_encoded_bytes());
        let path = state.join("project-trust").join(format!("{key}.json"));
        let epoch = read_epoch(&path)?;
        let record_identity = record_identity(&path)?;
        let previous = match read_limited(&path, 1024 * 1024) {
            Ok(bytes) => Some(
                serde_json::from_slice::<Baseline>(&bytes).map_err(|e| {
                    Error::Configuration(format!(
                        "信任记录损坏 {}：{e}；移除此记录后可重新审查",
                        path.display()
                    ))
                })?,
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let remembered = previous.as_ref() == Some(&baseline);
        let mut changes = Vec::new();
        if previous
            .as_ref()
            .is_some_and(|old| old.identity != baseline.identity)
        {
            changes.push("项目目录身份已替换：重新审查所有来源".into());
        }
        for (path, digest) in &baseline.sources {
            if previous.as_ref().and_then(|old| old.sources.get(path))
                != Some(digest)
            {
                changes
                    .push(format!("新增或变化：{} [{digest}]", path.display()));
            }
        }
        if let Some(old) = &previous {
            for path in old.sources.keys() {
                if !baseline.sources.contains_key(path) {
                    changes.push(format!("已移除：{}", path.display()));
                }
            }
        }
        Ok(Self {
            baseline,
            watched,
            path,
            remembered,
            changes,
            epoch,
            record_identity,
            persistent: false,
        })
    }

    /// 装配前后复核，防止审查窗口内替换来源。
    pub fn verify(&self, project: &ProjectScope) -> Result<()> {
        if project.root != self.baseline.root
            || project.workspace != self.baseline.workspace
        {
            return Err(Error::Configuration("信任租约作用域已变化".into()));
        }
        if self.persistent {
            self.verify_lease()?;
        }
        for (path, expected) in &self.watched {
            if !expected.unchanged(path)? {
                return Err(Error::Configuration(
                    "项目身份或来源在审查后发生变化；请重新启动审查".into(),
                ));
            }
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

fn capture(
    project: &ProjectScope,
) -> Result<(Baseline, BTreeMap<PathBuf, Watch>)> {
    let mut scan = Scan::default();
    scan.collect(&project.root.join(".magumu"), &project.root, 0)?;
    for name in ["config.jsonc", "config.json"] {
        let path = project.root.join(".magumu").join(name);
        if path.is_file() {
            let text = scan.text(&path)?;
            if let Ok(document) =
                composition_config::ParsedDocument::parse(&text)
            {
                scan.references(
                    document.value(),
                    path.parent().expect("config parent"),
                )?;
            }
        }
    }
    for directory in project
        .workspace
        .ancestors()
        .take_while(|p| p.starts_with(&project.root))
    {
        for name in ["AGENTS.md", "APPEND_SYSTEM.md"] {
            scan.collect(&directory.join(name), &project.root, 0)?;
        }
    }
    let mut identity = file_identity(&project.root)?;
    identity.push_str(&file_identity(&project.workspace)?);
    scan.watch_identity(&project.root)?;
    scan.watch_identity(&project.workspace)?;
    for name in [".git", ".jj"] {
        let path = project.root.join(name);
        scan.watch_identity(&path)?;
        if path.exists() {
            identity.push_str(&file_identity(&path)?);
            if path.is_file() {
                identity.push_str(&scan.hash(&path, super::FILE_LIMIT as u64)?);
            }
        }
    }
    Ok((
        Baseline {
            root: project.root.clone(),
            workspace: project.workspace.clone(),
            identity,
            sources: scan.sources,
        },
        scan.watched,
    ))
}

/// 首审总读取 128 MiB、1024 文件、4096 元数据项、128 外部引用。
/// 监控仅比较同一批元数据，任何变化直接撤权，重新启动后重算摘要。
#[derive(Default)]
struct Scan {
    sources: BTreeMap<PathBuf, String>,
    watched: BTreeMap<PathBuf, Watch>,
    bytes: u64,
    files: usize,
    references: usize,
}

const SCAN_BYTES: u64 = 128 * 1024 * 1024;

fn budget_error() -> Error {
    Error::Configuration(
        "项目信任审查超出总预算：128 MiB / 1024 文件 / 4096 元数据项 / 128 引用".into(),
    )
}

impl Scan {
    fn watch(&mut self, path: &Path) -> Result<()> {
        if self.watched.len() >= 4096 {
            return Err(budget_error());
        }
        self.watched
            .insert(path.to_owned(), Watch::capture(path, false)?);
        Ok(())
    }

    fn watch_identity(&mut self, path: &Path) -> Result<()> {
        if self.watched.len() >= 4096 {
            return Err(budget_error());
        }
        self.watched
            .insert(path.to_owned(), Watch::capture(path, true)?);
        Ok(())
    }

    fn charge(&mut self, bytes: u64) -> Result<()> {
        self.bytes = self.bytes.checked_add(bytes).ok_or_else(budget_error)?;
        if self.bytes > SCAN_BYTES {
            return Err(budget_error());
        }
        Ok(())
    }

    fn hash(&mut self, path: &Path, limit: u64) -> Result<String> {
        #[cfg(test)]
        HASH_READS.with(|count| count.set(count.get() + 1));
        self.files += 1;
        let length = fs::metadata(path)?.len();
        if self.files > 1024 || length > limit {
            return Err(budget_error());
        }
        if length > SCAN_BYTES.saturating_sub(self.bytes) {
            return Err(budget_error());
        }
        let before = metadata_stamp(path)?;
        let mut file = fs::File::open(path)?;
        let mut digest = Sha256::new();
        let mut buffer = [0u8; 65536];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            self.charge(count as u64)?;
            digest.update(&buffer[..count]);
        }
        if metadata_stamp(path)? != before {
            return Err(Error::Configuration(
                "审查期间来源变化，请重试".into(),
            ));
        }
        Ok(format!("{:x}", digest.finalize()))
    }

    fn text(&mut self, path: &Path) -> Result<String> {
        let length = fs::metadata(path)?.len();
        if length > super::FILE_LIMIT as u64 {
            return Err(budget_error());
        }
        self.charge(length)?;
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(length + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > length {
            return Err(budget_error());
        }
        String::from_utf8(bytes)
            .map_err(|error| Error::Configuration(error.to_string()))
    }

    fn collect(
        &mut self,
        path: &Path,
        root: &Path,
        depth: usize,
    ) -> Result<()> {
        if depth > 24 {
            return Err(budget_error());
        }
        self.watch(path)?;
        let metadata = match fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        if metadata.file_type().is_symlink() {
            return Err(Error::Configuration(format!(
                "审查来源须为项目内实体文件：{}",
                path.display(),
            )));
        }
        if metadata.is_dir() {
            for entry in fs::read_dir(path)? {
                self.collect(&entry?.path(), root, depth + 1)?;
            }
        } else if metadata.is_file() {
            let digest = self.hash(path, super::FILE_LIMIT as u64)?;
            self.sources.insert(
                path.strip_prefix(root).unwrap_or(path).to_owned(),
                digest,
            );
        } else {
            return Err(Error::Configuration(
                "审查来源须为普通文件或目录".into(),
            ));
        }
        Ok(())
    }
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
            metadata.mode()
        ))
    }
    #[cfg(not(unix))]
    {
        Ok(format!(
            "{:?}:{:?}:{}:{:?}",
            metadata.created()?,
            metadata.modified()?,
            metadata.len(),
            metadata.file_type()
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

impl Scan {
    /// 只解释配置协议中的固定字段；开放的 options/settings 保持纯数据。
    fn references(
        &mut self,
        value: &serde_json::Value,
        base: &Path,
    ) -> Result<()> {
        for (pointer, field, manifest) in [
            ("/components", "path", true),
            ("/roles", "system_prompt_file", false),
        ] {
            for entry in value
                .pointer(pointer)
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
            {
                if let Some(name) = entry.get(field).and_then(|v| v.as_str()) {
                    self.reference_file(&base.join(name), manifest)?;
                }
            }
        }
        for provider in value
            .get("providers")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
        {
            for model in provider
                .get("models")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
            {
                if let Some(name) =
                    model.get("prompt_file").and_then(|v| v.as_str())
                {
                    self.reference_file(&base.join(name), false)?;
                }
            }
        }
        Ok(())
    }

    fn reference_file(&mut self, input: &Path, manifest: bool) -> Result<()> {
        self.references += 1;
        if self.references > 128 {
            return Err(budget_error());
        }
        self.watch(input)?;
        if !input.try_exists()? {
            return Ok(());
        }
        let path = input.canonicalize()?;
        if self.sources.contains_key(&path) {
            return Ok(());
        }
        if !path.is_file() {
            return Err(Error::Configuration(format!(
                "引用来源须为普通文件：{}",
                path.display(),
            )));
        }
        self.watch(&path)?;
        let digest = self.hash(&path, SCAN_BYTES)?;
        self.sources.insert(path.clone(), digest);
        if manifest
            && matches!(
                path.extension().and_then(|v| v.to_str()),
                Some("json" | "jsonc")
            )
        {
            let text = self.text(&path)?;
            let document = composition_config::ParsedDocument::parse(&text)
                .map_err(|e| Error::Configuration(e.to_string()))?;
            // ComponentConfig 外部清单的唯一代码入口为根 path。
            if let Some(code) =
                document.value().get("path").and_then(|v| v.as_str())
            {
                self.reference_file(
                    &path.parent().expect("manifest parent").join(code),
                    false,
                )?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
thread_local! {
    static HASH_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod budget_tests {
    use super::*;

    #[test]
    fn ordinary_workspace_writes_preserve_trust_but_configuration_addition_revokes()
     {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("project");
        let workspace = root.join("worktree");
        fs::create_dir_all(&workspace).unwrap();
        for name in [".git", ".jj"] {
            fs::create_dir(root.join(name)).unwrap();
        }
        let project =
            ProjectScope::discover(&workspace, &workspace, false).unwrap();
        let review =
            Review::inspect(&project, &temporary.path().join("state")).unwrap();
        fs::write(root.join("new.rs"), "fn main() {}\n").unwrap();
        fs::write(workspace.join("journal.jsonl"), "{}\n").unwrap();
        fs::create_dir(workspace.join("state")).unwrap();
        fs::write(root.join(".git/index"), "index update").unwrap();
        fs::write(root.join(".jj/op"), "operation update").unwrap();
        review.verify(&project).unwrap();
        fs::create_dir(root.join(".magumu")).unwrap();
        fs::write(root.join(".magumu/config.json"), "{}").unwrap();
        assert!(review.verify(&project).is_err());
    }

    #[test]
    fn directory_entity_replacement_revokes_identity_watch() {
        for name in ["project", "worktree", ".git", ".jj"] {
            let temporary = tempfile::tempdir().unwrap();
            let root = temporary.path().join("project");
            let workspace = root.join("worktree");
            fs::create_dir_all(&workspace).unwrap();
            fs::create_dir(root.join(".git")).unwrap();
            fs::create_dir(root.join(".jj")).unwrap();
            let project =
                ProjectScope::discover(&workspace, &workspace, false).unwrap();
            let review =
                Review::inspect(&project, &temporary.path().join("state"))
                    .unwrap();
            let target = if name == "project" {
                root.clone()
            } else {
                root.join(name)
            };
            fs::rename(&target, temporary.path().join("retired")).unwrap();
            fs::create_dir(&target).unwrap();
            assert!(review.verify(&project).is_err(), "replaced {name}");
        }
    }

    #[test]
    fn worktree_pointer_content_changes_revoke_trust() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("project");
        fs::create_dir(&root).unwrap();
        fs::write(root.join(".git"), "gitdir: ../first\n").unwrap();
        let project = ProjectScope::discover(&root, &root, false).unwrap();
        let review =
            Review::inspect(&project, &temporary.path().join("state")).unwrap();
        fs::write(root.join(".git"), "gitdir: ../other\n").unwrap();
        assert!(review.verify(&project).is_err());
    }

    #[test]
    fn cumulative_budget_fails_before_additional_reads() {
        let mut scan = Scan::default();
        scan.charge(SCAN_BYTES - 1).unwrap();
        let error = scan.charge(2).unwrap_err();
        assert!(matches!(error, Error::Configuration(message)
            if message.contains("总预算")));
    }

    #[test]
    fn metadata_monitor_reuses_hash_and_revokes_on_change() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("project");
        fs::create_dir_all(root.join(".magumu")).unwrap();
        let source = root.join("AGENTS.md");
        fs::write(&source, temporary.path().as_os_str().as_encoded_bytes())
            .unwrap();
        let project = ProjectScope::discover(&root, &root, false).unwrap();
        let review =
            Review::inspect(&project, &temporary.path().join("state")).unwrap();
        let reads = HASH_READS.with(|count| count.get());
        assert!(reads > 0);
        review.verify(&project).unwrap();
        review.verify(&project).unwrap();
        assert_eq!(reads, HASH_READS.with(|count| count.get()));
        fs::write(source, "changed").unwrap();
        assert!(review.verify(&project).is_err());
        assert_eq!(reads, HASH_READS.with(|count| count.get()));
    }
}
