//! 项目信任绑定目录身份与来源快照；批准记录仅在成功关闭后原子提交。
use super::ProjectScope;
use magumu_agent::{Error, Result};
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

/// 当前审批快照；任何内容变化均需重新确认。
#[derive(Clone)]
pub struct Review {
    baseline: Baseline,
    path: PathBuf,
    /// 已保存的批准与当前快照完全一致。
    pub remembered: bool,
    /// 待审查的新增、修改或删除来源。
    pub changes: Vec<String>,
}

impl Review {
    /// 在计算池复核来源，发现变化后交组合根沿关闭路径撤权。
    pub async fn changed(&self, project: &ProjectScope) -> Error {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let review = self.clone();
            let project = project.clone();
            match tokio::task::spawn_blocking(move || review.verify(&project)).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => return error,
                Err(error) => return Error::Protocol(format!("项目信任复核任务失败：{error}")),
            }
        }
    }
    /// 显式撤销当前工作树的持久批准，其他作用域保持原状。
    pub fn revoke(&self) -> Result<()> {
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
    /// 只读取来源字节及文件身份，保持项目代码静止。
    pub fn inspect(project: &ProjectScope, state: &Path) -> Result<Self> {
        let baseline = capture(project)?;
        let key = hex(project.workspace.as_os_str().as_encoded_bytes());
        let path = state.join("project-trust").join(format!("{key}.json"));
        let previous = match fs::read(&path) {
            Ok(bytes) => Some(serde_json::from_slice::<Baseline>(&bytes).map_err(|e| {
                Error::Configuration(format!(
                    "信任记录损坏 {}：{e}；移除此记录后可重新审查",
                    path.display()
                ))
            })?),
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
            if previous.as_ref().and_then(|old| old.sources.get(path)) != Some(digest) {
                changes.push(format!("新增或变化：{} [{digest}]", path.display()));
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
            path,
            remembered,
            changes,
        })
    }

    /// 装配前后复核，防止审查窗口内替换来源。
    pub fn verify(&self, project: &ProjectScope) -> Result<()> {
        if capture(project)? != self.baseline {
            return Err(Error::Configuration(
                "项目身份或来源在审查后发生变化；请重新启动审查".into(),
            ));
        }
        Ok(())
    }

    /// 同目录临时文件、同步及原子替换；失败保留原批准记录。
    pub fn remember(&self, project: &ProjectScope) -> Result<()> {
        self.verify(project)?;
        let parent = self.path.parent().expect("trust parent");
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
        }
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(
            &serde_json::to_vec(&self.baseline).map_err(|e| Error::Configuration(e.to_string()))?,
        )?;
        temporary.as_file().sync_all()?;
        temporary
            .persist(&self.path)
            .map_err(|e| Error::Io(e.error.to_string()))?;
        fs::File::open(parent)?.sync_all()?;
        Ok(())
    }
}

fn capture(project: &ProjectScope) -> Result<Baseline> {
    let mut sources = BTreeMap::new();
    collect(&project.root.join(".magumu"), &project.root, &mut sources)?;
    for name in ["config.jsonc", "config.json"] {
        let path = project.root.join(".magumu").join(name);
        if path.is_file() {
            let text = fs::read_to_string(&path)?;
            if let Ok(document) = composition_config::ParsedDocument::parse(&text) {
                references(
                    document.value(),
                    path.parent().expect("config parent"),
                    &mut sources,
                    0,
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
            collect(&directory.join(name), &project.root, &mut sources)?;
        }
    }
    let mut identity = file_identity(&project.root)?;
    identity.push_str(&file_identity(&project.workspace)?);
    for name in [".git", ".jj"] {
        let path = project.root.join(name);
        if path.exists() {
            identity.push_str(&file_identity(&path)?);
            if path.is_file() {
                identity.push_str(&hex(&fs::read(path)?));
            }
        }
    }
    Ok(Baseline {
        root: project.root.clone(),
        workspace: project.workspace.clone(),
        identity,
        sources,
    })
}

fn collect(path: &Path, root: &Path, sources: &mut BTreeMap<PathBuf, String>) -> Result<()> {
    if path.components().count() > root.components().count() + 24 {
        return Err(Error::Configuration("项目来源目录超过 24 层".into()));
    }
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if metadata.file_type().is_symlink() {
        return Err(Error::Configuration(format!(
            "审查来源须为项目内实体文件：{}",
            path.display()
        )));
    }
    if sources.len() >= 4096 || metadata.len() > super::FILE_LIMIT as u64 {
        return Err(Error::Configuration("项目审查来源超出安全预算".into()));
    }
    if metadata.is_dir() {
        for entry in fs::read_dir(path)? {
            collect(&entry?.path(), root, sources)?;
        }
    } else if metadata.is_file() {
        sources.insert(
            path.strip_prefix(root).unwrap_or(path).to_owned(),
            hex(&fs::read(path)?),
        );
    }
    Ok(())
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

fn references(
    value: &serde_json::Value,
    base: &Path,
    sources: &mut BTreeMap<PathBuf, String>,
    depth: usize,
) -> Result<()> {
    if depth > 24 || sources.len() >= 4096 {
        return Err(Error::Configuration("来源引用超出审查预算".into()));
    }
    match value {
        serde_json::Value::Array(items) => {
            for item in items {
                references(item, base, sources, depth + 1)?;
            }
        }
        serde_json::Value::Object(fields) => {
            for (key, value) in fields {
                if matches!(key.as_str(), "path" | "system_prompt_file" | "prompt_file")
                    && let Some(name) = value.as_str()
                {
                    let path = base.join(name);
                    reference_file(&path, sources, depth + 1)?;
                }
                references(value, base, sources, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn reference_file(
    path: &Path,
    sources: &mut BTreeMap<PathBuf, String>,
    depth: usize,
) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let path = path.canonicalize()?;
    if sources.contains_key(&path) || !path.is_file() {
        return Ok(());
    }
    let metadata = fs::metadata(&path)?;
    if metadata.len() > 128 * 1024 * 1024 {
        return Err(Error::Configuration("引用代码超过 128 MiB 审查预算".into()));
    }
    let mut file = fs::File::open(&path)?;
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 65536];
    let mut total = 0u64;
    loop {
        let length = file.read(&mut buffer)?;
        if length == 0 {
            break;
        }
        total += length as u64;
        if total > 128 * 1024 * 1024 {
            return Err(Error::Configuration("引用来源读取超出审查预算".into()));
        }
        digest.update(&buffer[..length]);
    }
    sources.insert(path.clone(), format!("{:x}", digest.finalize()));
    if matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("json" | "jsonc")
    ) && metadata.len() <= super::FILE_LIMIT as u64
    {
        let text = fs::read_to_string(&path)?;
        let document = composition_config::ParsedDocument::parse(&text)
            .map_err(|e| Error::Configuration(e.to_string()))?;
        references(
            document.value(),
            path.parent().expect("source parent"),
            sources,
            depth + 1,
        )?;
    }
    Ok(())
}
