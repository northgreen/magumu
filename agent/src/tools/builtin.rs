//! 内置文件和进程工具：受管路径、有界输出、精确补丁比较及进程树取消回收
//!
//! 写入开始后的失败可能已有副作用，返回 PartialEffects，调用方不能盲目重试
use super::*;

pub(super) struct Builtin(
    pub(super) &'static str,
    pub(super) crate::AttachmentStore,
    pub(super) Rc<RefCell<Option<crate::Application>>>,
);
impl Tool for Builtin {
    fn execute_content(
        &self,
        ctx: ToolContext,
        args: Value,
    ) -> LocalFuture<Result<crate::ToolOutput>> {
        if self.0 != "fs.read" {
            let execution = self.execute(ctx, args);
            return Box::pin(async move { execution.await.map(Into::into) });
        }
        Box::pin(read_content(ctx, args, self.1.clone()))
    }
    fn execute(&self, ctx: ToolContext, args: Value) -> LocalFuture<Result<Value>> {
        let name = self.0;
        let application = self.2.borrow().clone();
        Box::pin(async move {
            if name == "process.exec" {
                let application =
                    application.ok_or_else(|| Error::Protocol("进程工具缺少已绑定宿主".into()))?;
                return execute_process(ctx, args, application).await;
            }
            let path = crate::components::workspace::resolve_tool(
                &ctx,
                args["path"].as_str().unwrap_or("").into(),
                name == "fs.patch",
            )
            .await?;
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
                    let replacement = args["replacement"].as_str().unwrap_or("");
                    tokio::fs::write(&path, replacement)
                        .await
                        .map_err(|error| {
                            Error::PartialEffects(format!(
                                "write to {} failed after it may have started: \
                             {error}; re-read before retrying",
                                path.display()
                            ))
                        })?;
                    Ok(json!({"written":true}))
                }
                "fs.search" => search(&ctx, path, args["query"].as_str().unwrap_or("")).await,
                _ => Err(Error::ToolUnavailable(name.into())),
            }
        })
    }
}
/// 路径规范化和权限仍来自工作区服务；图片按签名识别
async fn read_content(
    ctx: ToolContext,
    args: Value,
    store: crate::AttachmentStore,
) -> Result<crate::ToolOutput> {
    let path = crate::components::workspace::resolve_tool(
        &ctx,
        args["path"].as_str().unwrap_or("").into(),
        false,
    )
    .await?;
    let bytes = crate::attachments::read_path(&path).await?;
    if ctx.cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    if crate::attachments::is_image(&bytes) {
        let source = path
            .strip_prefix(&ctx.workspace)
            .unwrap_or(&path)
            .to_string_lossy()
            .into_owned();
        let image = tokio::task::spawn_blocking(move || store.import(&bytes, source))
            .await
            .map_err(|_| Error::Io("图片导入任务失败".into()))??;
        if ctx.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        return Ok(crate::ToolOutput {
            value: json!({"content": format!("图片 {}×{} {} ({}字节)",
                image.width, image.height, image.mime, image.bytes)}),
            content: vec![crate::ContentBlock::Image { image }],
        });
    }
    if bytes.len() > 1_048_576 {
        return Err(Error::Io(
            "file exceeds 1MiB; use a bounded file adapter".into(),
        ));
    }
    let text = String::from_utf8(bytes).map_err(|e| Error::Io(e.to_string()))?;
    Ok(json!({"content": text}).into())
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
                    matches.push(json!({
                        "path": path.strip_prefix(&ctx.workspace).unwrap_or(&path),
                        "line": i + 1,
                        "text": line.chars().take(500).collect::<String>(),
                    }));
                    if matches.len() >= 200 {
                        return Ok(json!({"matches":matches,"truncated":true}));
                    }
                }
            }
        }
    }
    Ok(json!({"matches":matches,"truncated":visited>10000}))
}
async fn execute_process(
    ctx: ToolContext,
    args: Value,
    application: crate::Application,
) -> Result<Value> {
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
    if let Some(pid) = pid
        && let Err(error) = crate::resources::child(&application, ctx.run, pid).await
    {
        terminate_group(Some(pid)).await;
        let _ = child.kill().await;
        let _ = child.wait().await;
        return Err(error);
    }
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
    let status = tokio::select! {
        biased;
        _ = ctx.cancel.cancelled() => {
            terminate_group(pid).await;
            let _ = child.start_kill();
            crate::resources::wait_child(&application, ctx.run, &mut child).await?;
            None
        },
        status = crate::resources::wait_child(&application, ctx.run, &mut child) => Some(status?),
    };
    let mut capture = Box::pin(async move {
        Ok::<_, Error>((
            out.await.map_err(|e| Error::Io(e.to_string()))??,
            err.await.map_err(|e| Error::Io(e.to_string()))??,
        ))
    });
    let ((stdout, truncated_out), (stderr, truncated_err)) = tokio::select! {
        biased;
        _ = ctx.cancel.cancelled() => {
            terminate_group(pid).await;
            let _ = capture.await;
            return Err(Error::Cancelled);
        },
        result = &mut capture => result?,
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
    Ok(json!({
        "exit_code": status.unwrap().code(),
        "stdout": stdout,
        "stderr": stderr,
        "truncated": truncated_out || truncated_err
    }))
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
