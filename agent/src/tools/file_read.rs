//! 文件文本页：原文字节与展示坐标分离，游标绑定打开文件的版本。
use super::*;
use serde::{Deserialize, Serialize};
use std::{fs::Metadata, path::Path};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use unicode_segmentation::UnicodeSegmentation;

pub(super) const DESCRIPTION: &str = concat!(
    "分页读取UTF-8原文或PNG/JPEG/WebP图片。文本text保留缩进、CRLF；",
    "complete表示选定行范围读完，next原样作为cursor续读。",
    "总行数未知时为null。",
    "例：{\"path\":\"src/lib.rs\",\"start_line\":20,\"end_line\":40,\"limit\":10}；",
    "续页{\"path\":\"src/lib.rs\",\"cursor\":上一页next}。",
    "图片返回ImageRef视觉内容，拒绝文本分页参数。",
);
const DEFAULT_LINES: u64 = 200;
const MAX_LINES: u64 = 2000;
const MAX_BYTES: usize = 65536;
const MAX_CHARS: usize = 16384;
const SEEK_BUDGET: u64 = 32 * 1024 * 1024;

#[cfg(test)]
#[path = "file_read_tests.rs"]
mod tests;

/// 所有坐标为1-based行号和0-based字节偏移，游标可直接回传。
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    version: String,
    byte: u64,
    line: u64,
    line_byte: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_line: Option<u64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    path: String,
    start_line: Option<u64>,
    end_line: Option<u64>,
    limit: Option<u64>,
    max_bytes: Option<usize>,
    max_chars: Option<usize>,
    cursor: Option<Cursor>,
}

pub(super) fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {"type": "string", "minLength": 1,
                "description": "授权工作区内相对或绝对路径"},
            "start_line": {"type": "integer", "minimum": 1,
                "description": "起始行，1-based；省略为1；与cursor互斥"},
            "end_line": {"type": "integer", "minimum": 1,
                "description": "含尾行的范围上限；与cursor互斥"},
            "limit": {"type": "integer", "minimum": 1,
                "maximum": MAX_LINES, "description": "每页最多行数，默认200"},
            "max_bytes": {"type": "integer", "minimum": 4,
                "maximum": MAX_BYTES, "description": "原文UTF-8字节上限，默认65536"},
            "max_chars": {"type": "integer", "minimum": 1,
                "maximum": MAX_CHARS, "description": "Unicode标量上限，默认16384"},
            "cursor": {"type": "object", "description": "原样回传next；文件变化报SourceChanged",
                "properties": {
                    "version": {"type": "string"},
                    "byte": {"type": "integer", "minimum": 0},
                    "line": {"type": "integer", "minimum": 1},
                    "line_byte": {"type": "integer", "minimum": 0},
                    "end_line": {"type": "integer", "minimum": 1}
                },
                "required": ["version", "byte", "line", "line_byte"],
                "additionalProperties": false
            }
        },
        "required": ["path"], "additionalProperties": false
    })
}

fn parse(args: Value) -> Result<ReadArgs> {
    let args: ReadArgs = serde_json::from_value(args)
        .map_err(|error| Error::InvalidArguments(error.to_string()))?;
    if args.cursor.is_some()
        && (args.start_line.is_some() || args.end_line.is_some())
    {
        return Err(Error::InvalidArguments("cursor与行范围互斥".into()));
    }
    if args.start_line == Some(0)
        || args
            .end_line
            .is_some_and(|end| end < args.start_line.unwrap_or(1))
        || !(1..=MAX_LINES).contains(&args.limit.unwrap_or(DEFAULT_LINES))
        || !(4..=MAX_BYTES).contains(&args.max_bytes.unwrap_or(MAX_BYTES))
        || !(1..=MAX_CHARS).contains(&args.max_chars.unwrap_or(MAX_CHARS))
    {
        return Err(Error::InvalidArguments("分页范围或页上限非法".into()));
    }
    Ok(args)
}

/// 长度、修改时间和文件身份共同标识来源，无须全文扫描。
pub(super) fn version(meta: &Metadata) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        format!(
            "{}:{}:{}:{}:{}:{}:{}",
            meta.dev(),
            meta.ino(),
            meta.len(),
            meta.mtime(),
            meta.mtime_nsec(),
            meta.ctime(),
            meta.ctime_nsec()
        )
    }
    #[cfg(not(unix))]
    {
        format!("{}:{:?}:{:?}", meta.len(), meta.modified(), meta.created())
    }
}

pub(super) async fn read(
    ctx: ToolContext,
    args: Value,
    store: crate::AttachmentStore,
    index: Rc<RefCell<super::file_read_index::LineIndex>>,
) -> Result<crate::ToolOutput> {
    let options = parse(args)?;
    let path = crate::components::workspace::resolve_tool(
        &ctx,
        options.path.clone(),
        false,
    )
    .await?;
    let meta = tokio::fs::metadata(&path).await?;
    if !meta.is_file() {
        return Err(crate::workspace::file_error(
            &path,
            crate::FileFailure::NotRegular,
        ));
    }
    let mut file = tokio::fs::File::open(&path).await?;
    let initial = file.metadata().await?;
    let mut signature = [0; 16];
    let count = file.read(&mut signature).await?;
    if crate::attachments::is_image(&signature[..count]) {
        return image(ctx, options, &path, store).await;
    }
    let stamp = version(&initial);
    let position =
        locate(&ctx, &mut file, &initial, &options, (&path, &stamp), &index)
            .await?;
    let output = page(&ctx, &mut file, &initial, &options, position).await?;
    let current = version(&file.metadata().await?);
    if current != stamp || version(&tokio::fs::metadata(&path).await?) != stamp
    {
        return Err(Error::SourceChanged {
            expected: stamp,
            actual: current,
        });
    }
    Ok(output.into())
}

async fn image(
    ctx: ToolContext,
    args: ReadArgs,
    path: &Path,
    store: crate::AttachmentStore,
) -> Result<crate::ToolOutput> {
    if args.start_line.is_some()
        || args.end_line.is_some()
        || args.limit.is_some()
        || args.max_bytes.is_some()
        || args.max_chars.is_some()
        || args.cursor.is_some()
    {
        return Err(Error::InvalidArguments("图片与文本分页参数冲突".into()));
    }
    let bytes = crate::attachments::read_path(path).await?;
    let source = path
        .strip_prefix(&ctx.workspace)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned();
    let image =
        tokio::task::spawn_blocking(move || store.import(&bytes, source))
            .await
            .map_err(|_| Error::Io("图片导入任务失败".into()))??;
    check_cancel(&ctx)?;
    Ok(crate::ToolOutput {
        value: json!({"content": format!("图片 {}×{} {} ({}字节)",
            image.width, image.height, image.mime, image.bytes)}),
        content: vec![crate::ContentBlock::Image { image }],
    })
}

fn check_cancel(ctx: &ToolContext) -> Result<()> {
    if ctx.cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    Ok(())
}

async fn locate(
    ctx: &ToolContext,
    file: &mut tokio::fs::File,
    meta: &Metadata,
    args: &ReadArgs,
    (path, stamp): (&Path, &str),
    index: &RefCell<super::file_read_index::LineIndex>,
) -> Result<Cursor> {
    check_cancel(ctx)?;
    if let Some(cursor) = &args.cursor {
        if cursor.version != stamp {
            return Err(Error::SourceChanged {
                expected: cursor.version.clone(),
                actual: stamp.into(),
            });
        }
        if cursor.byte > meta.len()
            || cursor.line == 0
            || cursor.line_byte > cursor.byte
        {
            return Err(Error::InvalidArguments("游标坐标非法".into()));
        }
        return Ok(cursor.clone());
    }
    let target = args.start_line.unwrap_or(1);
    let (line, byte) = index.borrow_mut().nearest(path, stamp, target);
    let cursor = Cursor {
        version: stamp.into(),
        byte,
        line,
        line_byte: 0,
        end_line: args.end_line,
    };
    if target == line {
        return Ok(cursor);
    }
    // 整段定位交给既有阻塞池，避免每8KiB跨线程往返；等待真实任务排空。
    let source = file.try_clone().await?.into_std().await;
    let cancel = ctx.cancel.clone();
    #[cfg(test)]
    tests::scan_job();
    let cursor = tokio::task::spawn_blocking(move || {
        scan(source, cursor, target, cancel)
    })
    .await
    .map_err(|_| Error::Io("文件定位任务失败".into()))??;
    check_cancel(ctx)?;
    index
        .borrow_mut()
        .remember(path, stamp, cursor.line, cursor.byte);
    Ok(cursor)
}

fn scan(
    mut file: std::fs::File,
    mut cursor: Cursor,
    target: u64,
    cancel: tokio_util::sync::CancellationToken,
) -> Result<Cursor> {
    use std::io::{Read, Seek};
    file.seek(std::io::SeekFrom::Start(cursor.byte))?;
    let mut buffer = [0; 65536];
    while cursor.line < target {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        #[cfg(test)]
        tests::scan_read();
        let count = file.read(&mut buffer)?;
        if count == 0 {
            return Err(Error::InvalidArguments("起始行超出文件".into()));
        }
        for byte in &buffer[..count] {
            cursor.byte += 1;
            if *byte == b'\n' {
                cursor.line += 1;
            }
            if cursor.line == target {
                break;
            }
        }
        if cursor.byte > SEEK_BUDGET {
            return Err(Error::InvalidArguments(
                "定位超过32MiB预算；使用已有next游标".into(),
            ));
        }
    }
    Ok(cursor)
}

async fn page(
    ctx: &ToolContext,
    file: &mut tokio::fs::File,
    meta: &Metadata,
    args: &ReadArgs,
    mut cursor: Cursor,
) -> Result<Value> {
    check_cancel(ctx)?;
    file.seek(std::io::SeekFrom::Start(cursor.byte)).await?;
    let bytes = args.max_bytes.unwrap_or(MAX_BYTES);
    let mut buffer = Vec::with_capacity(bytes + 8);
    file.take((bytes + 8) as u64)
        .read_to_end(&mut buffer)
        .await?;
    let text = match std::str::from_utf8(&buffer) {
        Ok(text) => text,
        Err(error)
            if error.error_len().is_none()
                && cursor.byte + (buffer.len() as u64) < meta.len() =>
        {
            std::str::from_utf8(&buffer[..error.valid_up_to()])
                .map_err(|_| Error::InvalidOutput("文件不是UTF-8".into()))?
        }
        Err(_) => return Err(Error::InvalidOutput("文件不是UTF-8".into())),
    };
    let start = cursor.clone();
    let mut end = 0;
    let mut chars = 0;
    let mut lines = 0;
    for (index, glyph) in text.grapheme_indices(true) {
        let width = glyph.chars().count();
        if index + glyph.len() > bytes
            || chars + width > args.max_chars.unwrap_or(MAX_CHARS)
        {
            break;
        }
        if cursor.end_line.is_some_and(|last| cursor.line > last)
            || lines >= args.limit.unwrap_or(DEFAULT_LINES)
        {
            break;
        }
        chars += width;
        end = index + glyph.len();
        cursor.byte += glyph.len() as u64;
        if glyph.ends_with('\n') {
            cursor.line += 1;
            cursor.line_byte = 0;
            lines += 1;
        } else {
            cursor.line_byte += glyph.len() as u64;
        }
    }
    if end == 0 && !buffer.is_empty() {
        return Err(Error::InvalidArguments(
            "单个字素超过页上限；提高max_bytes/max_chars".into(),
        ));
    }
    let eof = cursor.byte == meta.len();
    let complete =
        eof || cursor.end_line.is_some_and(|last| cursor.line > last);
    let total_lines = eof.then_some(if meta.len() == 0 {
        0
    } else {
        cursor.line - u64::from(cursor.line_byte == 0)
    });
    check_cancel(ctx)?;
    Ok(json!({
        "path": args.path, "version": cursor.version,
        "text": &text[..end], "start_line": start.line,
        "end_line": cursor.line - u64::from(end > 0 && cursor.line_byte == 0),
        "start_line_byte": start.line_byte, "end_line_byte": cursor.line_byte,
        "lines": lines + u64::from(cursor.line_byte > 0 && end > 0),
        "bytes": end, "chars": chars, "complete": complete,
        "total_lines": total_lines,
        "next": if complete { None } else { Some(cursor) }
    }))
}
