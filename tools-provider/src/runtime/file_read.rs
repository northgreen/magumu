//! 原文分页与版本游标；保留UTF-8字素、CRLF和有界定位。
use super::{AttachmentStore, ToolContext, file_read_index::LineIndex};
use crate::{ContentBlock, Error, Result, ToolOutput};
use composition_compat::Data;
use composition_host::compute::ComputePool;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{cell::RefCell, fs::Metadata, path::Path, rc::Rc};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use unicode_segmentation::UnicodeSegmentation;

#[cfg(test)]
#[path = "file_read_tests.rs"]
mod tests;

#[path = "file_read_timing.rs"]
mod timing;

const DEFAULT_LINES: u64 = 200;
const MAX_LINES: u64 = 2000;
const MAX_BYTES: usize = 65536;
const MAX_CHARS: usize = 16384;
const SEEK_BUDGET: u64 = 32 * 1024 * 1024;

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
    store: AttachmentStore,
    index: Rc<RefCell<LineIndex>>,
    compute: ComputePool,
) -> Result<ToolOutput> {
    let timing = timing::Identity::new(&ctx.invocation);
    timing::measure(timing.as_ref(), "read", async {
        let options = parse(args)?;
        let path = timing::measure(
            timing.as_ref(),
            "resolve",
            ctx.resolve(options.path.clone(), false),
        )
        .await?;
        let (mut file, initial, signature, count) =
            timing::measure(timing.as_ref(), "metadata_open", async {
                let meta = tokio::fs::metadata(&path).await?;
                if !meta.is_file() {
                    return Err(super::paths::file_error(
                        &path,
                        crate::FileFailure::NotRegular,
                    ));
                }
                let mut file = tokio::fs::File::open(&path).await?;
                let initial = file.metadata().await?;
                let mut signature = [0; 16];
                let count = file.read(&mut signature).await?;
                Ok((file, initial, signature, count))
            })
            .await?;
        if super::attachment_store::decoding::is_image(&signature[..count]) {
            return timing::measure(
                timing.as_ref(),
                "page_read",
                image(ctx, options, &path, store, &compute),
            )
            .await;
        }
        let stamp = version(&initial);
        let position = timing::measure(
            timing.as_ref(),
            "locate",
            locate(
                &ctx,
                &mut file,
                &initial,
                &options,
                (&path, &stamp),
                &index,
                &compute,
            ),
        )
        .await?;
        let output = timing::measure(
            timing.as_ref(),
            "page_read",
            page(&ctx, &mut file, &initial, &options, position),
        )
        .await?;
        timing::measure(timing.as_ref(), "version_check", async {
            let current = version(&file.metadata().await?);
            if current != stamp
                || version(&tokio::fs::metadata(&path).await?) != stamp
            {
                return Err(Error::SourceChanged {
                    expected: stamp,
                    actual: current,
                });
            }
            Ok(())
        })
        .await?;
        ToolContext::output(output)
    })
    .await
}
async fn image(
    ctx: ToolContext,
    args: ReadArgs,
    path: &Path,
    store: AttachmentStore,
    compute: &ComputePool,
) -> Result<ToolOutput> {
    if args.start_line.is_some()
        || args.end_line.is_some()
        || args.limit.is_some()
        || args.max_bytes.is_some()
        || args.max_chars.is_some()
        || args.cursor.is_some()
    {
        return Err(Error::InvalidArguments("图片与文本分页参数冲突".into()));
    }
    let bytes = read_path(path).await?.into_boxed_slice();
    let source = path
        .strip_prefix(&ctx.workspace)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
        .into_boxed_str();
    ctx.cancelled()?;
    if source.len() > 1024 {
        return Err(crate::attachments::invalid("图片来源过长"));
    }
    let cancel = ctx.cancel.clone();
    let image = compute
        .run(bytes.len().saturating_add(source.len()), move || {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            store.import(&bytes, source.into_string())
        })
        .await
        .map_err(|error| compute_error(error, "图片导入任务失败"))??;
    ctx.cancelled()?;
    Ok(ToolOutput {
        value: Data::from_json(json!({"content": format!(
            "图片 {}×{} {} ({}字节)", image.width, image.height,
            image.mime, image.bytes)}))?,
        content: vec![ContentBlock::Image(image)],
    })
}
async fn locate(
    ctx: &ToolContext,
    file: &mut tokio::fs::File,
    meta: &Metadata,
    args: &ReadArgs,
    (path, stamp): (&Path, &str),
    index: &RefCell<LineIndex>,
    compute: &ComputePool,
) -> Result<Cursor> {
    ctx.cancelled()?;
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
    let source = file.try_clone().await?.into_std().await;
    let cancel = ctx.cancel.clone();
    #[cfg(test)]
    tests::scan_job();
    let bytes =
        65_536 + std::mem::size_of::<Cursor>() + cursor.version.capacity();
    let cursor = compute
        .run(bytes, move || scan(source, cursor, target, cancel))
        .await
        .map_err(|error| compute_error(error, "文件定位任务失败"))??;
    ctx.cancelled()?;
    index
        .borrow_mut()
        .remember(path, stamp, cursor.line, cursor.byte);
    Ok(cursor)
}
fn compute_error(error: composition_compat::Error, panic: &str) -> Error {
    match error {
        composition_compat::Error::Panicked(_) => Error::Io(panic.into()),
        error => error.into(),
    }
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
    ctx.cancelled()?;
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
            || cursor.end_line.is_some_and(|last| cursor.line > last)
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
    ctx.cancelled()?;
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
pub(super) async fn read_path(path: &Path) -> Result<Vec<u8>> {
    let mut file = tokio::fs::File::open(path).await?;
    let meta = file.metadata().await?;
    if !meta.is_file() {
        return Err(crate::attachments::invalid("只接受常规文件"));
    }
    let mut bytes = Vec::new();
    (&mut file).take(32).read_to_end(&mut bytes).await?;
    let image = super::attachment_store::decoding::is_image(&bytes);
    let limit = if image {
        crate::attachments::MAX_IMAGE_BYTES
    } else {
        1_048_576
    };
    let too_large = || {
        if image {
            crate::attachments::invalid("图片超过8MiB")
        } else {
            Error::Io("file exceeds 1MiB; use a bounded file adapter".into())
        }
    };
    if meta.len() > limit as u64 {
        return Err(too_large());
    }
    (&mut file)
        .take((limit + 1 - bytes.len()) as u64)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > limit {
        return Err(too_large());
    }
    Ok(bytes)
}
