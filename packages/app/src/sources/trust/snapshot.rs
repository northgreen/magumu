//! 启动配置、显式引用及实体身份的有界快照。
use super::{Baseline, file_identity, metadata_stamp};
use crate::sources::{FILE_LIMIT, ProjectScope, selection};
use magumu_run_controller::{Error, Result};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

pub(super) fn capture(
    project: &ProjectScope,
) -> Result<(Baseline, BTreeMap<PathBuf, String>)> {
    let mut scan = Scan::default();
    // 与启动加载器共用候选选择，仅沿实际配置的引用读取。
    // 指令由 instructions 按 Reader 格式独立装配，目录其余文件无需读取。
    let path = selection::standard(&project.root.join(".magumu"), "config")
        .map_err(|error| Error::Configuration(error.to_string()))?;
    scan.collect(&path, &project.root)?;
    if path.is_file() {
        let text = scan.text(&path)?;
        // 原字节已纳入摘要；语法错误交正式装配在界面就绪后报告。
        // 只有完整解析成功的配置才提供引用来源。
        if let Ok(document) = composition_config::ParsedDocument::parse(&text) {
            scan.references(
                document.value(),
                path.parent().expect("config parent"),
            )?;
        }
    }
    let identity = scan.project_identity(project)?;
    Ok((
        Baseline {
            root: project.root.clone(),
            workspace: project.workspace.clone(),
            identity,
            sources: scan.sources,
        },
        scan.assembly_sources,
    ))
}

/// 首审总读取 128 MiB、1024 文件、4096 元数据项、128 外部引用。
/// 来源身份仅用于启动批准前后复核，目录时间戳不参与快照。
#[derive(Default)]
struct Scan {
    sources: BTreeMap<PathBuf, String>,
    assembly_sources: BTreeMap<PathBuf, String>,
    bytes: u64,
    files: usize,
    references: usize,
}

const SCAN_BYTES: u64 = 128 * 1024 * 1024;

fn budget_error() -> Error {
    Error::Configuration(
        concat!(
            "项目信任审查超出总预算：128 MiB / 1024 文件 / ",
            "4096 元数据项 / 128 引用",
        )
        .into(),
    )
}

impl Scan {
    fn project_identity(&mut self, project: &ProjectScope) -> Result<String> {
        let mut identity = String::new();
        for path in [&project.root, &project.workspace] {
            if !fs::symlink_metadata(path)?.is_dir() {
                return Err(Error::Configuration(format!(
                    "项目作用域须为实体目录：{}",
                    path.display(),
                )));
            }
            identity.push_str(&file_identity(path)?);
            self.entity(path)?;
        }
        for name in [".git", ".jj"] {
            let path = project.root.join(name);
            self.entity(&path)?;
            if path.exists() {
                identity.push_str(&file_identity(&path)?);
                if path.is_file() {
                    identity.push_str(&self.hash(&path, FILE_LIMIT as u64)?);
                }
            }
        }
        Ok(identity)
    }

    fn stamp(&mut self, path: &Path) -> Result<()> {
        if self.assembly_sources.len() >= 4096 {
            return Err(budget_error());
        }
        self.assembly_sources
            .insert(path.to_owned(), metadata_stamp(path)?);
        Ok(())
    }

    fn entity(&mut self, path: &Path) -> Result<()> {
        if self.assembly_sources.len() >= 4096 {
            return Err(budget_error());
        }
        let identity = match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_dir() => file_identity(path)?,
            Ok(_) => metadata_stamp(path)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                "missing".into()
            }
            Err(error) => return Err(error.into()),
        };
        self.assembly_sources.insert(path.to_owned(), identity);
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
        self.files += 1;
        let length = fs::metadata(path)?.len();
        if self.files > 1024
            || length > limit
            || length > SCAN_BYTES.saturating_sub(self.bytes)
        {
            return Err(budget_error());
        }
        let before = metadata_stamp(path)?;
        let digest = self.hash_contents(path)?;
        if metadata_stamp(path)? != before {
            return Err(Error::Configuration(
                "审查期间来源变化，请重试".into(),
            ));
        }
        Ok(digest)
    }

    fn hash_contents(&mut self, path: &Path) -> Result<String> {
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
        Ok(format!("{:x}", digest.finalize()))
    }

    fn text(&mut self, path: &Path) -> Result<String> {
        let length = fs::metadata(path)?.len();
        if length > FILE_LIMIT as u64 {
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

    fn collect(&mut self, path: &Path, root: &Path) -> Result<()> {
        self.stamp(path)?;
        let metadata = match fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        if !metadata.is_file() {
            return Err(Error::Configuration(format!(
                "审查来源须为项目内实体文件：{}",
                path.display(),
            )));
        }
        let parent = path.parent().expect("config parent");
        if !fs::symlink_metadata(parent)?.is_dir() {
            return Err(Error::Configuration(format!(
                "配置目录须为项目内实体目录：{}",
                parent.display(),
            )));
        }
        self.entity(parent)?;
        let digest = self.hash(path, FILE_LIMIT as u64)?;
        self.sources
            .insert(path.strip_prefix(root).unwrap_or(path).to_owned(), digest);
        Ok(())
    }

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
                    if manifest {
                        self.reference_file(&base.join(name), true)?;
                    } else {
                        self.prompt_file(&base.join(name))?;
                    }
                }
            }
        }
        self.model_prompts(value, base)
    }

    fn model_prompts(
        &mut self,
        value: &serde_json::Value,
        base: &Path,
    ) -> Result<()> {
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
                    self.prompt_file(&base.join(name))?;
                }
            }
        }
        Ok(())
    }

    fn prompt_file(&mut self, path: &Path) -> Result<()> {
        // 指令逻辑名称由 instructions 声明，后缀由 Reader 提供。
        // 提示词引用沿用这些名称；显式组件代码仍按可执行来源处理。
        if matches!(
            path.file_stem().and_then(|name| name.to_str()),
            Some("AGENTS" | "APPEND_SYSTEM")
        ) {
            return Ok(());
        }
        self.reference_file(path, false)
    }

    fn reference_file(&mut self, input: &Path, manifest: bool) -> Result<()> {
        self.references += 1;
        if self.references > 128 {
            return Err(budget_error());
        }
        self.stamp(input)?;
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
        self.stamp(&path)?;
        let digest = self.hash(&path, SCAN_BYTES)?;
        self.sources.insert(path.clone(), digest);
        if manifest
            && matches!(
                path.extension().and_then(|v| v.to_str()),
                Some("json" | "jsonc")
            )
        {
            self.manifest_code(&path)?;
        }
        Ok(())
    }

    fn manifest_code(&mut self, path: &Path) -> Result<()> {
        let text = self.text(path)?;
        // 清单原字节已纳入摘要；错误交正式组件装配报告。
        let Ok(document) = composition_config::ParsedDocument::parse(&text)
        else {
            return Ok(());
        };
        // ComponentConfig 外部清单的唯一代码入口为根 path。
        if let Some(code) =
            document.value().get("path").and_then(|v| v.as_str())
        {
            self.reference_file(
                &path.parent().expect("manifest parent").join(code),
                false,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cumulative_budget_fails_before_additional_reads() {
        let mut scan = Scan::default();
        scan.charge(SCAN_BYTES - 1).unwrap();
        let error = scan.charge(2).unwrap_err();
        assert!(matches!(error, Error::Configuration(message)
            if message.contains("总预算")));
    }
}
