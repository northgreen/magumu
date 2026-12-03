use super::*;
#[path = "../../tests/support/mod.rs"]
#[allow(dead_code)]
mod support;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

static READS: AtomicU64 = AtomicU64::new(0);
static JOBS: AtomicU64 = AtomicU64::new(0);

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
            locate(&ctx, &mut file, &meta, &args, (&path, &stamp), &index)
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
        locate(&ctx, &mut file, &meta, &next, (&path, &stamp), &index)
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
