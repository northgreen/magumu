//! 有界发现与 YAML 边界；正文没有解析或执行语义。
use super::{Skill, SourceError, SourceErrorKind, SourceResult};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
};

const HEADER_LIMIT: usize = 16 * 1024;
#[derive(Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct Header {
    name: String,
    description: String,
    #[serde(default)]
    disable_model_invocation: bool,
    #[serde(default)]
    path: Option<String>,
}
fn invalid(path: &Path) -> SourceError {
    SourceError::new(SourceErrorKind::InvalidFrontmatter, path)
}
fn io_failure(path: &Path, error: std::io::Error) -> SourceError {
    let kind = if error.kind() == std::io::ErrorKind::InvalidData {
        SourceErrorKind::InvalidEncoding
    } else {
        SourceErrorKind::Io
    };
    SourceError::new(kind, path)
}
/// 发现阶段只读取 frontmatter；正文仍留在文件中。
pub(super) fn metadata(path: &Path, root: &Path) -> SourceResult<(Skill, PathBuf)> {
    let (header, canonical) = frontmatter(path, root)?;
    Ok((parse(&header, &canonical)?.0, canonical))
}
pub(crate) fn frontmatter(path: &Path, root: &Path) -> SourceResult<(String, PathBuf)> {
    let canonical = super::super::files::trusted_path(path, root)?;
    let info = fs::metadata(&canonical).map_err(|error| io_failure(path, error))?;
    if !info.is_file() {
        return Err(SourceError::new(SourceErrorKind::NotRegularFile, path));
    }
    if info.len() > super::super::FILE_LIMIT as u64 {
        return Err(SourceError::new(SourceErrorKind::TooLarge, path));
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options
        .open(&canonical)
        .map_err(|_| SourceError::new(SourceErrorKind::Io, path))?;
    if !file
        .metadata()
        .map_err(|error| io_failure(path, error))?
        .is_file()
    {
        return Err(SourceError::new(SourceErrorKind::NotRegularFile, path));
    }
    let mut reader = BufReader::new(std::io::Read::take(file, HEADER_LIMIT as u64 + 1));
    let mut header = String::new();
    loop {
        let mut line = String::new();
        let count = reader
            .read_line(&mut line)
            .map_err(|error| io_failure(path, error))?;
        if count == 0 {
            return Err(invalid(path));
        }
        header.push_str(&line);
        if header.len() > HEADER_LIMIT {
            return Err(SourceError::new(SourceErrorKind::TooLarge, path));
        }
        if header.lines().count() > 1 && line.trim_end() == "---" {
            break;
        }
    }
    Ok((header, canonical))
}
/// 解析严格 YAML；path 如显式填写，须等于宿主发现的规范路径。
pub(super) fn parse<'a>(text: &'a str, path: &Path) -> SourceResult<(Skill, &'a str)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.split_inclusive('\n');
    if lines.next().map(str::trim_end) != Some("---") {
        return Err(invalid(path));
    }
    let mut offset = text.find('\n').ok_or_else(|| invalid(path))? + 1;
    let start = offset;
    for line in lines {
        if offset > HEADER_LIMIT {
            return Err(SourceError::new(SourceErrorKind::TooLarge, path));
        }
        if line.trim_end() == "---" {
            let header: Header =
                serde_yaml::from_str(&text[start..offset]).map_err(|_| invalid(path))?;
            return Ok((validate(header, path)?, &text[offset + line.len()..]));
        }
        offset += line.len();
    }
    Err(invalid(path))
}
fn validate(header: Header, path: &Path) -> SourceResult<Skill> {
    if path
        .to_str()
        .is_none_or(|text| text.chars().any(char::is_control))
    {
        return Err(SourceError::new(SourceErrorKind::InvalidEncoding, path));
    }
    let description = header
        .description
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if header.name.is_empty()
        || header.name.len() > 32
        || !header
            .name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
        || description.is_empty()
        || description.len() > 512
        || description.chars().any(char::is_control)
        || header.path.as_ref().is_some_and(|p| Path::new(p) != path)
    {
        return Err(invalid(path));
    }
    Ok(Skill {
        name: header.name,
        description,
        location: path.to_str().ok_or_else(|| invalid(path))?.into(),
        disable_model_invocation: header.disable_model_invocation,
    })
}
/// 根内递归有界、排序稳定；目录软链留在根内且只遍历一次。
pub(super) fn discover(root: &Path, budget: &mut usize) -> SourceResult<Vec<PathBuf>> {
    discover_documents(root, budget, false)
}
pub(crate) fn discover_documents(
    root: &Path,
    budget: &mut usize,
    prompts: bool,
) -> SourceResult<Vec<PathBuf>> {
    if !root.try_exists().map_err(|error| io_failure(root, error))? {
        return Ok(vec![]);
    }
    let canonical = root
        .canonicalize()
        .map_err(|error| io_failure(root, error))?;
    if !canonical.is_dir() {
        return Err(SourceError::new(SourceErrorKind::InvalidScope, root));
    }
    let mut pending = vec![root.to_owned()];
    let mut seen = BTreeSet::new();
    let mut found = vec![];
    while let Some(directory) = pending.pop() {
        let resolved = super::super::files::trusted_path(&directory, &canonical)?;
        if !seen.insert(resolved) {
            continue;
        }
        let entries = fs::read_dir(&directory).map_err(|error| io_failure(&directory, error))?;
        for entry in entries {
            *budget = budget
                .checked_sub(1)
                .ok_or_else(|| SourceError::new(SourceErrorKind::TooLarge, root))?;
            let path = entry.map_err(|error| io_failure(&directory, error))?.path();
            let real = super::super::files::trusted_path(&path, &canonical)?;
            if real.is_dir() {
                pending.push(path);
            } else if if prompts {
                path.extension().is_some_and(|e| e == "md")
            } else {
                path.file_name().is_some_and(|name| name == "SKILL.md")
            } {
                found.push(path);
            }
        }
    }
    found.sort();
    Ok(found)
}
