//! 内置指令格式身份与 Org 文档头；正文始终保持原文。
use super::{SourceError, SourceErrorKind, SourceResult};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// 同一逻辑入口采用明确歧义规则；别名具有相同处理语义。
pub(crate) const BUILTIN: &[&str] = &["md", "markdown", "mdown", "mkdn", "org"];

pub(crate) fn supported(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| BUILTIN.contains(&e))
}

/// 同目录同名的多个格式明确拒绝，避免无意重复注入。
pub(crate) fn select(directory: &Path, stem: &str) -> SourceResult<PathBuf> {
    select_with(directory, stem, BUILTIN)
}
pub(crate) fn select_with(
    directory: &Path,
    stem: &str,
    extensions: &[&str],
) -> SourceResult<PathBuf> {
    let mut found = None;
    for extension in extensions {
        let path = directory.join(format!("{stem}.{extension}"));
        if path.symlink_metadata().is_err() {
            continue;
        }
        if found.is_some() {
            return Err(SourceError::new(SourceErrorKind::AmbiguousFormat, &path));
        }
        found = Some(path);
    }
    Ok(found.unwrap_or_else(|| directory.join(format!("{stem}.md"))))
}

pub(crate) fn org(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "org")
}

/// Org 文件级关键字及文件顶部 property drawer；头后正文按字节切片保留。
/// 普通 Org 导出关键字允许存在；技能业务字段由调用方校验。
pub(crate) fn org_header<'a>(
    text: &'a str,
    path: &Path,
) -> SourceResult<(BTreeMap<String, String>, &'a str)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut fields = BTreeMap::new();
    let mut offset = 0;
    let mut drawer = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if offset > 16 * 1024 {
            return Err(SourceError::new(SourceErrorKind::TooLarge, path));
        }
        if trimmed.eq_ignore_ascii_case(":PROPERTIES:") {
            if drawer {
                return Err(invalid(path));
            }
            drawer = true;
        } else if trimmed.eq_ignore_ascii_case(":END:") {
            if !drawer {
                return Err(invalid(path));
            }
            drawer = false;
        } else if let Some(keyword) = trimmed.strip_prefix("#+") {
            let (key, value) = keyword.split_once(':').ok_or_else(|| invalid(path))?;
            let (key, value) = if key.eq_ignore_ascii_case("PROPERTY") {
                value
                    .trim()
                    .split_once(char::is_whitespace)
                    .ok_or_else(|| invalid(path))?
            } else {
                (key, value)
            };
            insert(&mut fields, key, value, path)?;
        } else if drawer {
            let field = trimmed.strip_prefix(':').ok_or_else(|| invalid(path))?;
            let (key, value) = field.split_once(':').ok_or_else(|| invalid(path))?;
            insert(&mut fields, key, value, path)?;
        } else {
            return Ok((fields, &text[offset..]));
        }
        offset += line.len();
    }
    if drawer {
        return Err(invalid(path));
    }
    Ok((fields, &text[offset..]))
}
fn insert(
    fields: &mut BTreeMap<String, String>,
    key: &str,
    value: &str,
    path: &Path,
) -> SourceResult<()> {
    let key = key.to_ascii_lowercase().replace('_', "-");
    if fields.insert(key, value.trim().into()).is_some() {
        return Err(invalid(path));
    }
    Ok(())
}
fn invalid(path: &Path) -> SourceError {
    SourceError::new(SourceErrorKind::InvalidFrontmatter, path)
}

/// Org 的元数据前缀在首个正文行之前终止；发现只消费最多16KiB。
pub(crate) fn header_complete(header: &str, path: &Path) -> bool {
    if !org(path) {
        return header.lines().count() > 1 && header.lines().last() == Some("---");
    }
    header
        .lines()
        .last()
        .is_some_and(|line| line.trim().eq_ignore_ascii_case(":END:"))
        || org_header(header, path).is_ok_and(|(_, body)| !body.is_empty())
}
