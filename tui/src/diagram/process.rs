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
// 队列断言与独立生命周期夹具共享进程级配额；仅串行这些测试，不改生产并发
#[cfg(test)]
static TEST_PROCESS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
const OUTPUT_BYTES: u64 = 524_288;
const PROTOCOL: &str = "NEXT-DIAGRAM/1\n";
#[cfg(test)]
#[path = "process_lifecycle_tests.rs"]
mod lifecycle_tests;
mod platform;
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
struct Worker(Child, Option<platform::Isolation>);
impl Worker {
    fn launch(mut command: Command) -> Result<Self, Failure> {
        let child = command.spawn().map_err(|_| Failure::Backend)?;
        let mut worker = Self(child, None);
        worker.1 = Some(platform::Isolation::attach(&worker.0).map_err(|_| Failure::Backend)?);
        Ok(worker)
    }
    fn terminate(&mut self) {
        // Windows先关闭Job，确保所有管道写端所属后代也终止，再join读线程
        self.1 = None;
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.terminate();
    }
}
fn worker_path() -> Result<std::path::PathBuf, Failure> {
    if let Some(path) = std::env::var_os("NEXT_AGENTS_DIAGRAM_WORKER") {
        return explicit_worker_path(path);
    }
    let executable = std::env::current_exe().map_err(|_| Failure::Backend)?;
    installed_worker_path(&executable)
}
fn explicit_worker_path(path: std::ffi::OsString) -> Result<std::path::PathBuf, Failure> {
    let path = std::path::PathBuf::from(path);
    path.is_absolute().then_some(path).ok_or(Failure::Backend)
}
fn installed_worker_path(executable: &std::path::Path) -> Result<std::path::PathBuf, Failure> {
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
    run_with_launcher(request, cancel, spawn_worker)
}
/// 可替换启动边界供本地生命周期夹具使用；生产固定为邻接/显式worker
fn run_with_launcher(
    request: &Request,
    cancel: &tokio_util::sync::CancellationToken,
    launch: impl FnOnce() -> Result<Worker, Failure>,
) -> Result<String, Failure> {
    let _slot = Slot::acquire()?;
    let mut worker = launch()?;
    let reader = output_reader(&mut worker)?;
    let input = worker.0.stdin.take().ok_or(Failure::Backend)?;
    let source = request.source.clone();
    // 输入也可能堵塞；交给独立线程，墙钟/取消覆盖写管道与读管道全生命周期
    let writer = std::thread::spawn(move || write_request(input, &source));
    let result = wait(&mut worker, request.options.timeout_ms, cancel);
    worker.terminate();
    // 两线程都必须join，即使其中一个报告I/O错误也不能提前丢弃另一个句柄
    let bytes = reader.join().map_err(|_| Failure::Backend);
    let written = writer.join().map_err(|_| Failure::Backend);
    let bytes = bytes?.map_err(|_| Failure::Backend)?;
    let written = written?;
    if bytes.len() as u64 > OUTPUT_BYTES {
        return Err(Failure::GridBudget);
    }
    result?;
    written.map_err(|_| Failure::Backend)?;
    decode(bytes)
}
fn spawn_worker() -> Result<Worker, Failure> {
    let mut command = Command::new(worker_path()?);
    command
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // Command直接传可执行路径，不经过shell；Windows由标准库编码/quote参数
    Worker::launch(command)
}
fn write_request(mut input: impl Write, source: &str) -> std::io::Result<()> {
    input.write_all(PROTOCOL.as_bytes())?;
    input.write_all(source.as_bytes())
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
    let text = text.strip_prefix(PROTOCOL).ok_or(Failure::Backend)?;
    match text {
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
    platform::limits()?;
    let mut source = String::new();
    std::io::stdin()
        .take(super::backend::MAX_SOURCE as u64 + PROTOCOL.len() as u64 + 1)
        .read_to_string(&mut source)?;
    #[cfg(windows)]
    platform::verify_attachment()?;
    let source = source
        .strip_prefix(PROTOCOL)
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "图表worker协议版本不匹配")
        })?
        .to_owned();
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
    stdout.write_all(PROTOCOL.as_bytes())?;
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
