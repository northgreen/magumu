//! 显式literal检索；有界盘点、版本绑定分页及路径逐项复核。
use super::{ToolContext, file_read};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tokio::io::AsyncReadExt;

const FILE_BYTES: usize = 1_048_576;
const PAGE_BYTES: usize = 32 * FILE_BYTES;
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    version: String,
    file: usize,
    line: usize,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    query: String,
    mode: Option<String>,
    limit: Option<usize>,
    context: Option<usize>,
    cursor: Option<Cursor>,
}

async fn inventory(ctx: &ToolContext, root: PathBuf) -> Result<Vec<PathBuf>> {
    let mut stack = vec![root];
    let mut files = Vec::new();
    let mut visited = 0;
    while let Some(path) = stack.pop() {
        ctx.cancelled()?;
        visited += 1;
        if visited > 10000 {
            return Err(Error::InvalidArguments(
                "搜索范围超过10000项；缩小path".into(),
            ));
        }
        let meta = tokio::fs::symlink_metadata(&path).await?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_file() {
            files.push(path);
            continue;
        }
        if !meta.is_dir()
            || path.file_name().is_some_and(|name| {
                name == ".git" || name == ".jj" || name == "target"
            })
        {
            continue;
        }
        let mut dir = tokio::fs::read_dir(path).await?;
        while let Some(entry) = dir.next_entry().await? {
            if stack.len() + visited >= 10000 {
                return Err(Error::InvalidArguments(
                    "搜索范围超过10000项；缩小path".into(),
                ));
            }
            stack.push(entry.path());
        }
        tokio::task::yield_now().await;
    }
    files.sort();
    Ok(files)
}
async fn stamp(
    ctx: &ToolContext,
    files: &[PathBuf],
    args: &Args,
) -> Result<String> {
    let mut hash = Sha256::new();
    hash.update(args.path.as_bytes());
    hash.update([0]);
    hash.update(args.query.as_bytes());
    hash.update((args.context.unwrap_or(0) as u64).to_le_bytes());
    for path in files {
        ctx.cancelled()?;
        hash.update(path.as_os_str().as_encoded_bytes());
        hash.update([0]);
        hash.update(
            file_read::version(&tokio::fs::metadata(path).await?).as_bytes(),
        );
    }
    Ok(format!("{:x}", hash.finalize()))
}
pub(super) async fn search(ctx: &ToolContext, args: Value) -> Result<Value> {
    let args: Args = serde_json::from_value(args)
        .map_err(|error| Error::InvalidArguments(error.to_string()))?;
    if args.query.is_empty()
        || args.query.contains(['\r', '\n'])
        || args.query.len() > 4096
        || args.mode.as_deref().is_some_and(|mode| mode != "literal")
        || !(1..=200).contains(&args.limit.unwrap_or(50))
        || args.context.unwrap_or(0) > 5
    {
        return Err(Error::InvalidArguments("搜索参数超出literal范围".into()));
    }
    let root = ctx.resolve(args.path.clone(), false).await?;
    let files = inventory(ctx, root).await?;
    let version = stamp(ctx, &files, &args).await?;
    let mut cursor = args.cursor.clone().unwrap_or(Cursor {
        version: version.clone(),
        file: 0,
        line: 0,
    });
    if cursor.version != version {
        return Err(Error::SourceChanged {
            expected: cursor.version,
            actual: version,
        });
    }
    if cursor.file > files.len() {
        return Err(Error::InvalidArguments("搜索游标超出文件范围".into()));
    }
    let mut matches = Vec::new();
    let mut skipped = Vec::new();
    let mut scanned = 0;
    while cursor.file < files.len()
        && scanned < PAGE_BYTES
        && matches.len() < args.limit.unwrap_or(50)
    {
        ctx.cancelled()?;
        let path = &files[cursor.file];
        let relative = path.strip_prefix(&ctx.workspace).unwrap_or(path);
        // 盘点后逐项重新解析，保留链接替换时的边界检查。
        let resolved = ctx
            .resolve(relative.to_string_lossy().into_owned(), false)
            .await?;
        let file = tokio::fs::File::open(&resolved).await?;
        if !file.metadata().await?.is_file() {
            return Err(super::paths::file_error(
                path,
                crate::FileFailure::NotRegular,
            ));
        }
        let mut buffer = Vec::new();
        file.take((FILE_BYTES + 1) as u64)
            .read_to_end(&mut buffer)
            .await?;
        scanned += buffer.len();
        let reason = if buffer.len() > FILE_BYTES {
            Some("file_byte_limit")
        } else if std::str::from_utf8(&buffer).is_err() {
            Some("not_utf8")
        } else {
            None
        };
        if let Some(reason) = reason {
            skipped.push(json!({"path": relative, "reason": reason}));
            cursor.file += 1;
            cursor.line = 0;
            continue;
        }
        let text = std::str::from_utf8(&buffer)
            .map_err(|_| Error::InvalidOutput("搜索文件不是UTF-8".into()))?;
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        scan_lines(&args, relative, &lines, &mut cursor, &mut matches);
        if cursor.line >= lines.len() {
            cursor.file += 1;
            cursor.line = 0;
        }
        tokio::task::yield_now().await;
    }
    let current = stamp(ctx, &files, &args).await?;
    if version != current {
        return Err(Error::SourceChanged {
            expected: version,
            actual: current,
        });
    }
    let complete = cursor.file == files.len();
    Ok(
        json!({"mode": "literal", "matches": matches, "skipped": skipped,
        "scanned_bytes": scanned, "complete": complete,
        "next": if complete { None } else { Some(cursor) }}),
    )
}
fn scan_lines(
    args: &Args,
    path: &Path,
    lines: &[&str],
    cursor: &mut Cursor,
    matches: &mut Vec<Value>,
) {
    let context = args.context.unwrap_or(0);
    while cursor.line < lines.len() && matches.len() < args.limit.unwrap_or(50)
    {
        let line = cursor.line;
        cursor.line += 1;
        if !lines[line].contains(&args.query) {
            continue;
        }
        let start = line.saturating_sub(context);
        let end = (line + context + 1).min(lines.len());
        let excerpt: Vec<Value> = (start..end)
            .map(|index| {
                let text: String = lines[index].chars().take(500).collect();
                json!({"line": index + 1, "text": text,
                "complete": text.len() == lines[index].len()})
            })
            .collect();
        matches.push(json!({"path": path, "line": line + 1,
            "read_start_line": start + 1, "read_end_line": end,
            "context": excerpt}));
    }
}
