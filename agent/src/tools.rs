use crate::{Error, Id, LocalFuture, Permission, Result, ToolSpec, resolve};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::PathBuf,
    rc::{Rc, Weak},
};
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

#[derive(Clone)]
pub struct ToolContext {
    pub agent: Id,
    pub task: Id,
    pub run: Id,
    pub workspace: PathBuf,
    pub cancel: CancellationToken,
    pub progress: mpsc::Sender<String>,
}
pub trait Tool {
    fn execute(&self, context: ToolContext, args: Value) -> LocalFuture<Result<Value>>;
}
struct Entry {
    spec: ToolSpec,
    implementation: Rc<dyn Tool>,
}
#[derive(Default)]
struct Registry {
    next: u64,
    entries: BTreeMap<String, Entry>,
}
#[derive(Clone, Default)]
pub struct Tools {
    registry: Rc<RefCell<Registry>>,
    pub(crate) locks: Rc<RefCell<BTreeMap<PathBuf, Rc<Mutex<()>>>>>,
}
pub struct Registration {
    registry: Weak<RefCell<Registry>>,
    name: String,
    generation: u64,
}
impl Drop for Registration {
    fn drop(&mut self) {
        if let Some(registry) = self.registry.upgrade() {
            let mut registry = registry.borrow_mut();
            if registry
                .entries
                .get(&self.name)
                .is_some_and(|e| e.spec.generation == self.generation)
            {
                registry.entries.remove(&self.name);
            }
        }
    }
}
impl Tools {
    pub fn register(
        &self,
        mut spec: ToolSpec,
        implementation: impl Tool + 'static,
    ) -> Result<Registration> {
        if spec.name.starts_with("agent.")
            || spec.name.starts_with("component.")
            || spec.name == "history.read"
        {
            return Err(Error::Configuration("reserved host tool namespace".into()));
        }
        crate::schema::check_schema(&spec.input)?;
        crate::schema::check_schema(&spec.output)?;
        if spec.name.is_empty()
            || spec.name.len() > 31
            || !spec
                .name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        {
            return Err(Error::Configuration("invalid tool name".into()));
        }
        let mut registry = self.registry.borrow_mut();
        if registry.entries.contains_key(&spec.name) {
            return Err(Error::Configuration("duplicate tool".into()));
        }
        registry.next += 1;
        spec.generation = registry.next;
        let name = spec.name.clone();
        let generation = spec.generation;
        registry.entries.insert(
            name.clone(),
            Entry {
                spec,
                implementation: Rc::new(implementation),
            },
        );
        Ok(Registration {
            registry: Rc::downgrade(&self.registry),
            name,
            generation,
        })
    }
    pub fn snapshot(&self) -> Vec<ToolSpec> {
        self.registry
            .borrow()
            .entries
            .values()
            .map(|e| e.spec.clone())
            .collect()
    }
    pub fn available(&self, spec: &ToolSpec) -> bool {
        self.registry
            .borrow()
            .entries
            .get(&spec.name)
            .is_some_and(|e| e.spec.generation == spec.generation)
    }
    pub async fn execute(
        &self,
        spec: &ToolSpec,
        context: ToolContext,
        args: Value,
    ) -> Result<Value> {
        self.execute_checked(spec, context, args, || Box::pin(async { Ok(()) }))
            .await
    }
    pub async fn execute_checked<F>(
        &self,
        spec: &ToolSpec,
        context: ToolContext,
        args: Value,
        check: F,
    ) -> Result<Value>
    where
        F: FnOnce() -> LocalFuture<Result<()>>,
    {
        crate::schema::validate(&spec.input, &args)?;
        let implementation = {
            let registry = self.registry.borrow();
            let entry = registry
                .entries
                .get(&spec.name)
                .filter(|e| e.spec.generation == spec.generation)
                .ok_or_else(|| Error::ToolUnavailable(spec.name.clone()))?;
            entry.implementation.clone()
        };
        let lock = if spec.parallel {
            None
        } else {
            Some(
                self.locks
                    .borrow_mut()
                    .entry(context.workspace.clone())
                    .or_default()
                    .clone(),
            )
        };
        let _guard = if let Some(lock) = &lock {
            Some(
                tokio::select! {_ = context.cancel.cancelled()=>return Err(Error::Cancelled),guard=lock.lock()=>guard},
            )
        } else {
            None
        };
        if context.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if !self.available(spec) {
            return Err(Error::ToolUnavailable(spec.name.clone()));
        }
        check().await?;
        let output = tokio::task::spawn_local(
            async move { implementation.execute(context, args).await }.in_current_span(),
        )
        .await
        .map_err(|e| {
            Error::PartialEffects(format!(
                "tool panicked after possible effects: {e}; inspect before retrying"
            ))
        })??;
        crate::schema::validate(&spec.output, &output)
            .map_err(|e| Error::InvalidOutput(e.to_string()))?;
        Ok(output)
    }
    pub fn builtins(&self) -> Result<Vec<Registration>> {
        let mut registrations = Vec::new();
        for (name, description, input, permission) in [
            (
                "fs.read",
                "Read a UTF-8 file",
                json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}),
                Permission::Read,
            ),
            (
                "fs.list",
                "List directory entries",
                json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}),
                Permission::Read,
            ),
            (
                "fs.search",
                "Search UTF-8 files by literal text",
                json!({"type":"object","properties":{"path":{"type":"string"},"query":{"type":"string","minLength":1}},"required":["path","query"],"additionalProperties":false}),
                Permission::Read,
            ),
            (
                "fs.patch",
                "Replace exact expected file contents",
                json!({"type":"object","properties":{"path":{"type":"string"},"expected":{"type":"string"},"replacement":{"type":"string"}},"required":["path","expected","replacement"],"additionalProperties":false}),
                Permission::Write,
            ),
            (
                "process.exec",
                "Run an explicit program and argument array; no implicit shell",
                json!({"type":"object","properties":{"program":{"type":"string","minLength":1},"args":{"type":"array","items":{"type":"string"}}},"required":["program","args"],"additionalProperties":false}),
                Permission::Execute,
            ),
        ] {
            registrations.push(self.register(
                ToolSpec {
                    name: name.into(),
                    description: description.into(),
                    input,
                    output: json!({"type":"object"}),
                    generation: 0,
                    permission,
                    parallel: name != "fs.patch" && name != "process.exec",
                },
                Builtin(name),
            )?);
        }
        Ok(registrations)
    }
}
struct Builtin(&'static str);
impl Tool for Builtin {
    fn execute(&self, ctx: ToolContext, args: Value) -> LocalFuture<Result<Value>> {
        let name = self.0;
        Box::pin(async move {
            if name == "process.exec" {
                return execute_process(ctx, args).await;
            }
            let path = resolve(
                &ctx.workspace,
                args["path"].as_str().unwrap_or(""),
                name == "fs.patch",
            )?;
            match name {
                "fs.read" => {
                    if tokio::fs::metadata(&path).await?.len() > 1_048_576 {
                        return Err(Error::Io(
                            "file exceeds 1MiB; use a bounded file adapter".into(),
                        ));
                    }
                    let bytes = tokio::fs::read(&path).await?;
                    if bytes.len() > 1_048_576 {
                        return Err(Error::Io(
                            "file exceeds 1MiB; use a bounded file adapter".into(),
                        ));
                    }
                    let text = String::from_utf8(bytes).map_err(|e| Error::Io(e.to_string()))?;
                    Ok(json!({"content":text}))
                }
                "fs.list" => {
                    let mut dir = tokio::fs::read_dir(path).await?;
                    let mut entries = Vec::new();
                    while let Some(entry) = dir.next_entry().await? {
                        if entries.len() >= 4096 {
                            return Err(Error::Io("directory exceeds 4096 entries".into()));
                        }
                        entries.push(entry.file_name().to_string_lossy().into_owned());
                    }
                    entries.sort();
                    Ok(json!({"entries":entries}))
                }
                "fs.patch" => {
                    let expected = args["expected"].as_str().unwrap_or("");
                    let actual = if path.exists() {
                        tokio::fs::read_to_string(&path).await?
                    } else {
                        String::new()
                    };
                    if actual != expected {
                        return Err(Error::Conflict {
                            expected: hash(expected),
                            actual: hash(&actual),
                        });
                    }
                    if ctx.cancel.is_cancelled() {
                        return Err(Error::Cancelled);
                    }
                    tokio::fs::write(&path, args["replacement"].as_str().unwrap_or("")).await.map_err(|e|Error::PartialEffects(format!("write to {} failed after it may have started: {e}; re-read before retrying",path.display())))?;
                    Ok(json!({"written":true}))
                }
                "fs.search" => search(&ctx, path, args["query"].as_str().unwrap_or("")).await,
                _ => Err(Error::ToolUnavailable(name.into())),
            }
        })
    }
}
fn hash(text: &str) -> u64 {
    text.bytes()
        .fold(0, |h, b| h.wrapping_mul(31).wrapping_add(u64::from(b)))
}
async fn search(ctx: &ToolContext, path: PathBuf, query: &str) -> Result<Value> {
    let mut stack = vec![path];
    let mut matches = Vec::new();
    let mut visited = 0;
    while let Some(path) = stack.pop() {
        if ctx.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        visited += 1;
        if visited > 10000 {
            break;
        }
        let meta = tokio::fs::symlink_metadata(&path).await?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if path
                .file_name()
                .is_some_and(|n| n == ".git" || n == ".jj" || n == "target")
            {
                continue;
            }
            let mut dir = tokio::fs::read_dir(path).await?;
            while let Some(entry) = dir.next_entry().await? {
                stack.push(entry.path());
            }
        } else if meta.len() <= 1_048_576
            && let Ok(text) = tokio::fs::read_to_string(&path).await
        {
            for (i, line) in text.lines().enumerate() {
                if line.contains(query) {
                    matches.push(json!({"path":path.strip_prefix(&ctx.workspace).unwrap_or(&path),"line":i+1,"text":line.chars().take(500).collect::<String>()}));
                    if matches.len() >= 200 {
                        return Ok(json!({"matches":matches,"truncated":true}));
                    }
                }
            }
        }
    }
    Ok(json!({"matches":matches,"truncated":visited>10000}))
}
async fn execute_process(ctx: ToolContext, args: Value) -> Result<Value> {
    use tokio::io::AsyncReadExt;
    let mut command = tokio::process::Command::new(args["program"].as_str().unwrap_or(""));
    command
        .args(
            args["args"]
                .as_array()
                .unwrap_or(&vec![])
                .iter()
                .filter_map(Value::as_str),
        )
        .current_dir(&ctx.workspace)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn()?;
    let pid = child.id();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let progress = ctx.progress.clone();
    let read = move |mut stream: Box<dyn tokio::io::AsyncRead + Unpin>| {
        let progress = progress.clone();
        async move {
            let mut result = Vec::new();
            let mut chunk = [0; 4096];
            let mut truncated = false;
            loop {
                let n = stream.read(&mut chunk).await?;
                if n == 0 {
                    break;
                }
                let _ = progress.try_send(String::from_utf8_lossy(&chunk[..n]).into_owned());
                let remain = 262144usize.saturating_sub(result.len());
                result.extend_from_slice(&chunk[..n.min(remain)]);
                truncated |= n > remain;
            }
            Ok::<_, std::io::Error>((String::from_utf8_lossy(&result).into_owned(), truncated))
        }
    };
    let out = tokio::task::spawn_local(read(Box::new(stdout)));
    let err = tokio::task::spawn_local(read(Box::new(stderr)));
    let status = tokio::select! {biased; _ = ctx.cancel.cancelled()=>{
        terminate_group(pid).await;
        let _=child.kill().await;child.wait().await?;None
    },status=child.wait()=>Some(status?)};
    let mut capture = Box::pin(async move {
        Ok::<_, Error>((
            out.await.map_err(|e| Error::Io(e.to_string()))??,
            err.await.map_err(|e| Error::Io(e.to_string()))??,
        ))
    });
    let ((stdout, truncated_out), (stderr, truncated_err)) = tokio::select! {
        biased;
        _ = ctx.cancel.cancelled()=>{terminate_group(pid).await;let _=capture.await;return Err(Error::Cancelled);},
        result=&mut capture=>result?,
    };
    if status.is_none() {
        return Err(Error::Cancelled);
    }
    if !status.as_ref().unwrap().success() {
        return Err(Error::CommandFailed {
            code: status.as_ref().unwrap().code(),
            stdout,
            stderr,
            truncated: truncated_out || truncated_err,
        });
    }
    Ok(
        json!({"exit_code":status.unwrap().code(),"stdout":stdout,"stderr":stderr,"truncated":truncated_out||truncated_err}),
    )
}
async fn terminate_group(pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = pid {
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(pid as i32),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
    #[cfg(windows)]
    if let Some(pid) = pid {
        let _ = tokio::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .output()
            .await;
    }
}
