//! 显式literal检索：有界目录盘点、常规文件扫描和版本绑定的续页。
use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;
use tokio::io::AsyncReadExt;

pub(super) const DESCRIPTION: &str = concat!(
    "在工作区内按literal字面文本检索UTF-8常规文件；query绝非正则。",
    "每条返回path、line、read_start_line/read_end_line及上下文；",
    "complete/next表示是否完成，next原样传cursor。",
    "例：{\"path\":\"src\",\"query\":\"fn main\",\"limit\":20,\"context\":2}。",
    "跳过链接、FIFO、设备、非UTF-8及超过1MiB文件并明确列出skipped；",
    "目录盘点最多10000项，每页扫描最多32MiB。",
);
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

pub(super) fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {"type": "string", "minLength": 1,
                "description": "工作区内文件或目录，相对和绝对路径等价"},
            "query": {"type": "string", "minLength": 1, "maxLength": 1024,
                "description": "字面查询，单行，区分大小写"},
            "mode": {"type": "string", "enum": ["literal"],
                "description": "显式literal模式，省略仍为literal"},
            "limit": {"type": "integer", "minimum": 1, "maximum": 200,
                "description": "匹配行上限，默认50"},
            "context": {"type": "integer", "minimum": 0, "maximum": 5,
                "description": "匹配前后上下文行，默认0"},
            "cursor": {"type": "object", "description": "原样传回next，范围/查询/文件变更报SourceChanged",
                "properties": {
                    "version": {"type": "string"},
                    "file": {"type": "integer", "minimum": 0},
                    "line": {"type": "integer", "minimum": 0}
                },
                "required": ["version", "file", "line"],
                "additionalProperties": false
            }
        },
        "required": ["path", "query"], "additionalProperties": false
    })
}

async fn inventory(ctx: &ToolContext, root: PathBuf) -> Result<Vec<PathBuf>> {
    let mut stack = vec![root];
    let mut files = Vec::new();
    let mut visited = 0;
    while let Some(path) = stack.pop() {
        cancelled(ctx)?;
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
fn cancelled(ctx: &ToolContext) -> Result<()> {
    if ctx.cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    Ok(())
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
        cancelled(ctx)?;
        hash.update(path.as_os_str().as_encoded_bytes());
        hash.update([0]);
        hash.update(
            super::file_read::version(&tokio::fs::metadata(path).await?)
                .as_bytes(),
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
    let root = crate::components::workspace::resolve_tool(
        ctx,
        args.path.clone(),
        false,
    )
    .await?;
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
        cancelled(ctx)?;
        let path = &files[cursor.file];
        // 每次读取重新进入路径权威，拒绝盘点后替换成逃逸链接的目标。
        let relative = path.strip_prefix(&ctx.workspace).unwrap_or(path);
        let resolved = crate::components::workspace::resolve_tool(
            ctx,
            relative.to_string_lossy().into_owned(),
            false,
        )
        .await?;
        let file = tokio::fs::File::open(&resolved).await?;
        if !file.metadata().await?.is_file() {
            return Err(crate::workspace::file_error(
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
