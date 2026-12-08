use super::*;
#[path = "../../tests/support/mod.rs"]
#[allow(dead_code)]
mod support;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

static READS: AtomicU64 = AtomicU64::new(0);
static JOBS: AtomicU64 = AtomicU64::new(0);

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(16))]
    #[test]
    fn shared_compute_read_preserves_pages_and_stale_cursor_errors(
        body in "[a-z 中]{1,64}",
        start in 2u64..32,
        crlf in proptest::bool::ANY,
    ) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap()
            .block_on(tokio::task::LocalSet::new().run_until(
                check_shared_read(body, start, crlf),
            ));
    }

    #[test]
    fn shared_compute_image_read_preserves_metadata(
        width in 1u32..16,
        height in 1u32..16,
        color in proptest::prelude::any::<[u8; 4]>(),
    ) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap()
            .block_on(tokio::task::LocalSet::new().run_until(
                check_shared_image(width, height, color),
            ));
    }

    #[test]
    fn shared_compute_image_capacity_boundary(
        width in 1u32..16,
        height in 1u32..16,
        color in proptest::prelude::any::<[u8; 3]>(),
        gap in 1usize..4096,
    ) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap()
            .block_on(tokio::task::LocalSet::new().run_until(async {
                for gap in [0, gap] {
                    check_image_capacity_boundary(width, height, color, gap).await;
                }
            }));
    }
}

fn padded_jpeg(
    width: u32,
    height: u32,
    color: [u8; 3],
    size: usize,
) -> Vec<u8> {
    let pixels = image::RgbImage::from_pixel(width, height, image::Rgb(color));
    let mut encoded = std::io::Cursor::new(Vec::new());
    pixels
        .write_to(&mut encoded, image::ImageFormat::Jpeg)
        .unwrap();
    let original = encoded.into_inner();
    assert_eq!(&original[..2], &[0xff, 0xd8]);
    let mut output = Vec::with_capacity(size);
    output.extend_from_slice(&original[..2]);
    let mut remaining = size - original.len();
    while remaining > 0 {
        let mut chunk = remaining.min(65_537);
        if (1..4).contains(&(remaining - chunk)) {
            chunk -= 4;
        }
        assert!(chunk >= 4);
        // JPEG COM长度包括两字节长度字段，内容是合法的任意注释数据。
        output.extend_from_slice(&[0xff, 0xfe]);
        output.extend_from_slice(&((chunk - 2) as u16).to_be_bytes());
        output.resize(output.len() + chunk - 4, b'x');
        remaining -= chunk;
    }
    output.extend_from_slice(&original[2..]);
    assert_eq!(output.len(), size);
    output
}

async fn check_image_capacity_boundary(
    width: u32,
    height: u32,
    color: [u8; 3],
    gap: usize,
) {
    let env = support::Environment::new().await;
    let mut relative = std::path::PathBuf::new();
    for _ in 0..4 {
        relative.push("d".repeat(200));
    }
    relative.push(format!("{}.jpg", "x".repeat(216)));
    let source = relative.to_str().unwrap();
    assert_eq!(source.len(), 1024);
    let path = env.root.path().join(&relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let bytes = padded_jpeg(
        width,
        height,
        color,
        crate::attachments::MAX_IMAGE_BYTES - gap,
    );
    std::fs::write(&path, &bytes).unwrap();
    let store = AttachmentStore::new(env.root.path().join("attachments"));
    let pool = env.application.compute();
    let index = Rc::new(RefCell::new(LineIndex::default()));
    let args = json!({"path":source});
    let output = read(
        context(env.root.path(), &env),
        args.clone(),
        store.clone(),
        index.clone(),
        pool.clone(),
    )
    .await
    .unwrap();
    let [ContentBlock::Image(image)] = output.content.as_slice() else {
        panic!("容量边界应返回真实图片");
    };
    assert_eq!((image.width, image.height), (width, height));
    assert_eq!(image.mime, "image/jpeg");
    assert_eq!(image.bytes, bytes.len() as u64);
    assert_eq!(image.source, source);
    let small = ComputePool::new(1, 2, 2, 1_048_576).unwrap();
    let failure = read(
        context(env.root.path(), &env),
        args,
        store,
        index,
        small.clone(),
    )
    .await
    .unwrap_err();
    assert_eq!(
        failure,
        Error::from(composition_compat::Error::PayloadTooLarge)
    );
    assert_eq!(small.status().active, 0);
    small.close().await.unwrap();
    pool.close().await.unwrap();
    env.close().await;
}

async fn check_shared_image(width: u32, height: u32, color: [u8; 4]) {
    let env = support::Environment::new().await;
    let pixels =
        image::RgbaImage::from_pixel(width, height, image::Rgba(color));
    let mut encoded = std::io::Cursor::new(Vec::new());
    pixels
        .write_to(&mut encoded, image::ImageFormat::Png)
        .unwrap();
    std::fs::write(env.root.path().join("image.png"), encoded.get_ref())
        .unwrap();
    let pool = env.application.compute();
    let registrations = env
        .directory
        .builtins_with_compute(
            AttachmentStore::new(env.root.path().join("attachments")),
            pool.clone(),
        )
        .unwrap();
    let invocation = env.invocation("fs.read", json!({"path":"image.png"}));
    let output = env
        .executor
        .execute(invocation, env.capabilities.clone())
        .await
        .unwrap()
        .unwrap();
    let [ContentBlock::Image(image)] = output.content.as_slice() else {
        panic!("fs.read应返回图片内容");
    };
    assert_eq!((image.width, image.height), (width, height));
    assert_eq!(image.mime, "image/png");
    assert_eq!(image.bytes, encoded.get_ref().len() as u64);
    pool.close().await.unwrap();
    let closed = env.call("fs.read", json!({"path":"image.png"})).await;
    assert!(matches!(closed, Err(Error::Protocol(_))));
    drop(registrations);
    env.close().await;
}

async fn check_shared_read(body: String, start: u64, crlf: bool) {
    let env = support::Environment::new().await;
    let root = &env.root;
    let line = format!("{body}{}", if crlf { "\r\n" } else { "\n" });
    std::fs::write(root.path().join("text"), line.repeat(40)).unwrap();
    let store = AttachmentStore::new(root.path().join("attachments"));
    let pool = env.application.compute();
    let registrations = env
        .directory
        .builtins_with_compute(store, pool.clone())
        .unwrap();
    let page = env
        .call(
            "fs.read",
            json!({
                "path":"text", "start_line":start, "limit":1,
            }),
        )
        .await
        .unwrap();
    assert_eq!(page["text"], line);
    assert_eq!(page["start_line"], start);
    assert_eq!(pool.status().active, 0);
    std::fs::write(root.path().join("text"), "changed\n").unwrap();
    let stale = env
        .call(
            "fs.read",
            json!({
                "path":"text", "cursor":page["next"],
            }),
        )
        .await;
    assert!(matches!(stale, Err(Error::SourceChanged { .. })));
    pool.close().await.unwrap();
    let closed = env
        .call(
            "fs.read",
            json!({
                "path":"text", "start_line":2,
            }),
        )
        .await;
    assert!(matches!(closed, Err(Error::Protocol(_))));
    drop(registrations);
    env.close().await;
}

pub(super) fn scan_read() {
    READS.fetch_add(1, Ordering::Relaxed);
}
pub(super) fn scan_job() {
    JOBS.fetch_add(1, Ordering::Relaxed);
}

fn cpu_ticks() -> u64 {
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
        let fields: Vec<_> = stat
            .rsplit_once(')')
            .unwrap()
            .1
            .split_whitespace()
            .collect();
        fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap()
    }
    #[cfg(not(target_os = "linux"))]
    0
}

fn context(root: &Path, env: &support::Environment) -> ToolContext {
    ToolContext {
        invocation: crate::capabilities::Invocation {
            execution: magumu_agent::ExecutionId("read-sample".into()),
            invocation: magumu_agent::InvocationId("read-sample".into()),
            name: "fs.read".into(),
            generation: 1,
            arguments: composition_compat::Data::Null,
        },
        caller: env.ctx.clone(),
        capabilities: env.capabilities.clone(),
        workspace: root.to_path_buf(),
        cancel: tokio_util::sync::CancellationToken::new(),
    }
}

fn fixture() -> (tempfile::TempDir, String) {
    let root = tempfile::tempdir().unwrap();
    let seed = root.path().to_string_lossy();
    let text = format!("{seed} 中e\u{301}👨‍👩‍👧‍👦\r\n").repeat(180_000);
    std::fs::write(root.path().join("text"), &text).unwrap();
    (root, text)
}

fn summarize(name: &str, mut values: Vec<u128>) {
    values.sort_unstable();
    if let Ok(path) = std::env::var("MAGUMU_READ_SAMPLE") {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(file, "{}", json!({"stage":name, "us":values})).unwrap();
    }
    eprintln!(
        "{name}: n={} p50={}us p95={}us",
        values.len(),
        values[values.len() / 2],
        values[(values.len() * 95).div_ceil(100) - 1],
    );
}

// 使用临时随机文件；页缓存由写入预热，首次样本仅表示调用冷启动。
#[tokio::test]
#[ignore = "短样本性能测量，显式运行并保留原始输出"]
async fn high_line_performance_sample() {
    tokio::task::LocalSet::new().run_until(sample()).await;
}
async fn sample() {
    let env = support::Environment::new().await;
    let (root, text) = fixture();
    let ctx = context(root.path(), &env);
    let mut file = tokio::fs::File::open(root.path().join("text"))
        .await
        .unwrap();
    let meta = file.metadata().await.unwrap();
    let stamp = version(&meta);
    let index =
        RefCell::new(super::super::file_read_index::LineIndex::default());
    let compute = ComputePool::new(1, 2, 2, 1_048_576).unwrap();
    let path = root.path().join("text");
    let args = parse(json!({"path":"text", "start_line":160_000,
        "limit":1}))
    .unwrap();
    let mut locating = Vec::new();
    let mut paging = Vec::new();
    let mut cursors = Vec::new();
    let mut cpu = Vec::new();
    let mut reads = Vec::new();
    let mut jobs = Vec::new();
    let baseline = std::env::var_os("MAGUMU_READ_BASELINE").is_some();
    for sample in 0..21 {
        let initial_cpu = cpu_ticks();
        let initial_reads = READS.load(Ordering::Relaxed);
        let initial_jobs = JOBS.load(Ordering::Relaxed);
        let start = Instant::now();
        let cursor = if baseline {
            baseline_locate(&ctx, &mut file, &args, &stamp)
                .await
                .unwrap()
        } else {
            locate(
                &ctx,
                &mut file,
                &meta,
                &args,
                (&path, &stamp),
                &index,
                &compute,
            )
            .await
            .unwrap()
        };
        let elapsed = start.elapsed().as_micros();
        if sample == 0 {
            eprintln!("call-cold locate={elapsed}us bytes={}", text.len());
            summarize("locate-call-cold", vec![elapsed]);
            summarize("file-bytes", vec![text.len() as u128]);
        } else {
            locating.push(elapsed);
            cpu.push((cpu_ticks() - initial_cpu) as u128);
            reads.push((READS.load(Ordering::Relaxed) - initial_reads) as u128);
            jobs.push((JOBS.load(Ordering::Relaxed) - initial_jobs) as u128);
        }
        let start = Instant::now();
        let output = page(&ctx, &mut file, &meta, &args, cursor).await.unwrap();
        paging.push(start.elapsed().as_micros());
        assert_eq!(output["start_line"], 160_000);
        let next =
            parse(json!({"path":"text", "cursor":output["next"]})).unwrap();
        let start = Instant::now();
        locate(
            &ctx,
            &mut file,
            &meta,
            &next,
            (&path, &stamp),
            &index,
            &compute,
        )
        .await
        .unwrap();
        cursors.push(start.elapsed().as_micros());
    }
    summarize("locate-warm", locating);
    summarize("page-utf8-json-warm", paging);
    summarize("cursor-warm", cursors);
    summarize("locate-cpu-ticks-warm", cpu);
    summarize("locate-read-calls-warm", reads);
    summarize("locate-blocking-jobs-warm", jobs);
    env.close().await;
}

// 保留原定位算法作为对照，单次测量可用相同工具链复验前后差异。
async fn baseline_locate(
    ctx: &ToolContext,
    file: &mut tokio::fs::File,
    args: &ReadArgs,
    stamp: &str,
) -> Result<Cursor> {
    ctx.cancelled()?;
    file.rewind().await?;
    let mut cursor = Cursor {
        version: stamp.into(),
        byte: 0,
        line: 1,
        line_byte: 0,
        end_line: args.end_line,
    };
    let mut buffer = [0; 8192];
    while cursor.line < args.start_line.unwrap_or(1) {
        ctx.cancelled()?;
        scan_read();
        scan_job();
        let count = file.read(&mut buffer).await?;
        if count == 0 {
            return Err(Error::InvalidArguments("起始行超出文件".into()));
        }
        for byte in &buffer[..count] {
            cursor.byte += 1;
            if *byte == b'\n' {
                cursor.line += 1;
            }
            if cursor.line == args.start_line.unwrap_or(1) {
                break;
            }
        }
        if cursor.byte > SEEK_BUDGET {
            return Err(Error::InvalidArguments(
                "定位超过32MiB预算；使用已有next游标".into(),
            ));
        }
        tokio::task::yield_now().await;
    }
    Ok(cursor)
}

#[tokio::test]
async fn cancelled_scan_drains_and_keeps_file_usable() {
    let (root, _) = fixture();
    let cancel = tokio_util::sync::CancellationToken::new();
    let source = std::fs::File::open(root.path().join("text")).unwrap();
    let cursor = Cursor {
        version: version(&source.metadata().unwrap()),
        byte: 0,
        line: 1,
        line_byte: 0,
        end_line: None,
    };
    let signal = cancel.clone();
    let work = tokio::task::spawn_blocking(move || {
        scan(source, cursor, 160_000, cancel)
    });
    signal.cancel();
    assert!(matches!(work.await.unwrap(), Err(Error::Cancelled)));
    std::fs::remove_file(root.path().join("text")).unwrap();
}
