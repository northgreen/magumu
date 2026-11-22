//! 纯Rust子进程隔离不可信布局，父进程限时、限输出，worker先限地址空间/CPU
//! 管道仅传UTF-8源码/网格；业务组件边界仍为ComponentValue DTO，无JSON封包
use super::{Failure, Options, Request};
use std::{
    io::{Read, Write},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
const OUTPUT_BYTES: u64 = 524_288;
#[cfg(test)]
#[path = "process_tests.rs"]
mod tests;
struct Slot;
impl Slot {
    fn acquire() -> Result<Self, Failure> {
        ACTIVE
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < 2).then_some(n + 1)
            })
            .map(|_| Self)
            .map_err(|_| Failure::QueueFull)
    }
}
impl Drop for Slot {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::AcqRel);
    }
}
/// Drop在所有异常/超时路径回收子进程；不留下僵尸或脱管后台布局
struct Worker(Child);
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn worker_path() -> Result<std::path::PathBuf, Failure> {
    let executable = std::env::current_exe().map_err(|_| Failure::Backend)?;
    let mut directory = executable.parent().ok_or(Failure::Backend)?;
    if directory
        .file_name()
        .is_some_and(|name| name == "deps" || name == "examples")
    {
        directory = directory.parent().ok_or(Failure::Backend)?;
    }
    Ok(directory.join(format!(
        "next-diagram-worker{}",
        std::env::consts::EXE_SUFFIX
    )))
}
pub(super) fn run(
    request: &Request,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<String, Failure> {
    let _slot = Slot::acquire()?;
    let mut worker = spawn_worker(&request.source)?;
    let reader = output_reader(&mut worker)?;
    let result = wait(&mut worker, request.options.timeout_ms, cancel);
    if result.is_err() {
        let _ = worker.0.kill();
    }
    let bytes = reader
        .join()
        .map_err(|_| Failure::Backend)?
        .map_err(|_| Failure::Backend)?;
    result?;
    decode(bytes)
}
fn spawn_worker(source: &str) -> Result<Worker, Failure> {
    let mut worker = Worker(
        Command::new(worker_path()?)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Failure::Backend)?,
    );
    worker
        .0
        .stdin
        .take()
        .ok_or(Failure::Backend)?
        .write_all(source.as_bytes())
        .map_err(|_| Failure::Backend)?;
    Ok(worker)
}
fn output_reader(
    worker: &mut Worker,
) -> Result<std::thread::JoinHandle<std::io::Result<Vec<u8>>>, Failure> {
    let stdout = worker.0.stdout.take().ok_or(Failure::Backend)?;
    // 输出线程只读取有界管道；退出/kill必定关闭写端，join不会遗留任务
    Ok(std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout
            .take(OUTPUT_BYTES + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes)
    }))
}
fn decode(bytes: Vec<u8>) -> Result<String, Failure> {
    if bytes.len() as u64 > OUTPUT_BYTES {
        return Err(Failure::GridBudget);
    }
    let text = String::from_utf8(bytes).map_err(|_| Failure::Backend)?;
    match text.as_str() {
        "ERR grid\n" => Err(Failure::GridBudget),
        "ERR timeout\n" => Err(Failure::Timeout),
        "ERR syntax\n" => Err(Failure::InvalidSource),
        _ => text
            .strip_prefix("OK\n")
            .map(str::to_owned)
            .ok_or(Failure::Backend),
    }
}
fn wait(
    worker: &mut Worker,
    timeout: u32,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<(), Failure> {
    let deadline = Instant::now() + Duration::from_millis(timeout.into());
    loop {
        if cancel.is_cancelled() {
            return Err(Failure::Cancelled);
        }
        match worker.0.try_wait().map_err(|_| Failure::Backend)? {
            Some(status) if status.success() => return Ok(()),
            Some(_) => return Err(Failure::Backend),
            None if Instant::now() >= deadline => return Err(Failure::Timeout),
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    }
}
/// 只有worker调用。不能在多线程宿主内设置全局进程限额
pub fn worker_main() -> std::io::Result<()> {
    limits()?;
    let mut source = String::new();
    std::io::stdin()
        .take(super::backend::MAX_SOURCE as u64 + 1)
        .read_to_string(&mut source)?;
    let request = Request {
        source,
        generation: 0,
        options: Options {
            max_columns: 512,
            max_rows: 512,
            max_cells: 65_536,
            timeout_ms: 1000,
            source_detail: false,
        },
    };
    let reply = super::backend::render_in_worker(&request);
    let mut stdout = std::io::stdout().lock();
    if let Some(failure) = reply.failure {
        return stdout.write_all(match failure {
            Failure::GridBudget => b"ERR grid\n",
            Failure::Timeout => b"ERR timeout\n",
            Failure::InvalidSource => b"ERR syntax\n",
            _ => b"ERR backend\n",
        });
    }
    stdout.write_all(b"OK\n")?;
    for row in reply.rows {
        writeln!(stdout, "{}", row.text)?;
    }
    Ok(())
}
#[cfg(target_os = "linux")]
fn limits() -> std::io::Result<()> {
    for (resource, bytes) in [(libc::RLIMIT_AS, 192 * 1024 * 1024), (libc::RLIMIT_CPU, 1)] {
        let limit = libc::rlimit {
            rlim_cur: bytes,
            rlim_max: bytes,
        };
        // SAFETY:有效的局部rlimit指针；仅降低本worker限额，不影响父进程
        if unsafe { libc::setrlimit(resource, &limit) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}
#[cfg(not(target_os = "linux"))]
fn limits() -> std::io::Result<()> {
    // TODO:提供其他平台的硬内存限额后开放默认布局；不能静默退回无隔离线程
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "此平台尚无图表进程内存隔离",
    ))
}
