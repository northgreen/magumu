//! 与宿主 reactor 解耦的 argv 边界；返回前 join 全部工作线程并 reap 子进程。
use super::*;
use std::{
    ffi::{OsStr, OsString},
    io::Read,
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

pub(super) fn io(error: std::io::Error) -> Failure {
    Failure::Io(error.to_string())
}
pub(super) fn text(bytes: &[u8]) -> Result<&str> {
    std::str::from_utf8(bytes).map_err(|_| Failure::InvalidOutput)
}

pub(super) async fn run<I, S>(
    root: &Path,
    kind: Kind,
    args: I,
    cancel: &CancellationToken,
) -> Result<Vec<u8>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    if cancel.is_cancelled() {
        return Err(Failure::Cancelled);
    }
    let root = root.to_owned();
    let args: Vec<OsString> = args
        .into_iter()
        .map(|value| value.as_ref().to_owned())
        .collect();
    let stop = cancel.child_token();
    let guard = CancelOnDrop(stop.clone());
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let worker = std::thread::Builder::new()
        .name("vcs-process".into())
        .spawn(move || {
            let result = execute(&root, kind, args, &stop);
            let _ = sender.send(result);
        })
        .map_err(io)?;
    let result = receiver.await;
    worker
        .join()
        .map_err(|_| Failure::Io("VCS 工作线程异常退出".into()))?;
    drop(guard);
    result.map_err(|_| Failure::Io("VCS 工作线程丢失结果".into()))?
}
struct CancelOnDrop(CancellationToken);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn execute(
    root: &Path,
    kind: Kind,
    args: Vec<OsString>,
    cancel: &CancellationToken,
) -> Result<Vec<u8>> {
    if cancel.is_cancelled() {
        return Err(Failure::Cancelled);
    }
    let mut process = Process::spawn(root, kind, args)?;
    let (Some(stdout), Some(stderr)) = (process.child.stdout.take(), process.child.stderr.take())
    else {
        process.terminate();
        return Err(Failure::InvalidOutput);
    };
    let output = std::thread::scope(|scope| {
        let (sender, receiver) = mpsc::channel();
        let setup = spawn_reader(scope, 0, stdout, sender.clone())
            .and_then(|_| spawn_reader(scope, 1, stderr, sender));
        let result = setup.and_then(|_| process.finish(receiver, cancel));
        if result.is_err() {
            process.terminate();
        }
        result
    })?;
    if !output.status.success() {
        return Err(Failure::Process {
            program: process.program.into(),
            code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }
    Ok(output.stdout)
}

type PipeResult = (usize, Result<Vec<u8>>);
fn spawn_reader<'scope, 'env>(
    scope: &'scope std::thread::Scope<'scope, 'env>,
    index: usize,
    reader: impl Read + Send + 'scope,
    sender: mpsc::Sender<PipeResult>,
) -> Result<()> {
    std::thread::Builder::new()
        .name("vcs-output".into())
        .spawn_scoped(scope, move || {
            let _ = sender.send((index, read_pipe(reader)));
        })
        .map_err(io)?;
    Ok(())
}
fn read_pipe(reader: impl Read) -> Result<Vec<u8>> {
    let mut bytes = vec![];
    reader.take(1_048_577).read_to_end(&mut bytes).map_err(io)?;
    if bytes.len() > 1_048_576 {
        return Err(Failure::InvalidOutput);
    }
    Ok(bytes)
}
struct Output {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    status: ExitStatus,
}
struct Process {
    child: Child,
    id: u32,
    program: &'static str,
}
impl Process {
    fn spawn(root: &Path, kind: Kind, args: Vec<OsString>) -> Result<Self> {
        let program = if kind == Kind::Git { "git" } else { "jj" };
        let mut command = configured_command(root, kind, program);
        command.args(args);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let child = command.spawn().map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                Failure::MissingExecutable(program.into())
            } else {
                io(error)
            }
        })?;
        Ok(Self {
            id: child.id(),
            child,
            program,
        })
    }
    fn finish(
        &mut self,
        receiver: mpsc::Receiver<PipeResult>,
        cancel: &CancellationToken,
    ) -> Result<Output> {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut pipes: [Option<Vec<u8>>; 2] = [None, None];
        let mut status = None;
        loop {
            if cancel.is_cancelled() {
                return Err(Failure::Cancelled);
            }
            if Instant::now() >= deadline {
                return Err(Failure::Io("VCS 进程超过30秒".into()));
            }
            if status.is_none() {
                status = self.child.try_wait().map_err(io)?;
            }
            if pipes.iter().all(Option::is_some)
                && let Some(status) = status
            {
                return Ok(Output {
                    stdout: pipes[0].take().unwrap_or_default(),
                    stderr: pipes[1].take().unwrap_or_default(),
                    status,
                });
            }
            match receiver.recv_timeout(Duration::from_millis(5)) {
                Ok((index, result)) => pipes[index] = Some(result?),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    if pipes.iter().any(Option::is_none) {
                        return Err(Failure::InvalidOutput);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }
    fn terminate(&mut self) {
        #[cfg(unix)]
        {
            // SAFETY: 此 PID 是本方法创建的独立进程组，负号仅指定该组。
            unsafe {
                nix::libc::kill(-(self.id as i32), nix::libc::SIGKILL);
            }
        }
        #[cfg(windows)]
        terminate_tree_windows(self.id);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            self.terminate();
        }
    }
}
fn configured_command(root: &Path, kind: Kind, program: &str) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        command.env_remove(name);
    }
    if kind == Kind::Git {
        command.args([
            "--no-pager",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.quotePath=false",
            "-c",
            "core.fsmonitor=false",
        ]);
        command.env("GIT_TERMINAL_PROMPT", "0");
    } else {
        command.args(["--no-pager", "--color=never", "--quiet"]);
    }
    command
}
#[cfg(windows)]
fn terminate_tree_windows(id: u32) {
    let result = Command::new("taskkill")
        .args(["/T", "/F", "/PID"])
        .arg(id.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut process) = result else { return };
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if matches!(process.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = process.kill();
    let _ = process.wait();
}
