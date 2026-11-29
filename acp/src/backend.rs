//! 受信外部stdio进程作为完整Agent执行提供者，绝不注册Model。
use agent_client_protocol as acp;
use composition_compat::{GuestContext, ObjectRef};
use magumu_agent::{
    Application, Error, LocalFuture, Result,
    components::{execution, execution_observer::Observer},
};
use std::{collections::BTreeMap, process::Stdio, rc::Rc};
use tokio::io::AsyncReadExt;
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

struct Backend {
    config: magumu_agent::external::ExternalAgent,
    application: Application,
}

impl execution::AgentProvider for Backend {
    fn execute(
        &self,
        context: GuestContext,
        input: execution::Input,
        observer: ObjectRef<Observer>,
    ) -> LocalFuture<Result<()>> {
        let config = self.config.clone();
        let application = self.application.clone();
        Box::pin(async move { execute(application, config, context, input, observer).await })
    }
}

/// 仅装配受信声明，不在配置解析/装配阶段启动子进程。
pub async fn install(
    application: &Application,
    configurations: &BTreeMap<String, magumu_agent::external::ExternalAgent>,
) -> Result<()> {
    if configurations.is_empty() {
        return Ok(());
    }
    let providers = configurations
        .iter()
        .map(|(name, config)| {
            (
                name.clone(),
                Rc::new(Backend {
                    config: config.clone(),
                    application: application.clone(),
                }) as Rc<dyn execution::AgentProvider>,
            )
        })
        .collect();
    execution::install(application, providers).await
}

async fn execute(
    application: Application,
    config: magumu_agent::external::ExternalAgent,
    context: GuestContext,
    input: execution::Input,
    observer: ObjectRef<Observer>,
) -> Result<()> {
    let mut command = tokio::process::Command::new(&config.program);
    command
        .args(&config.args)
        .env_clear()
        .current_dir(
            std::path::PathBuf::try_from(input.workspace.clone())
                .map_err(|error| Error::Protocol(error.to_string()))?,
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // No host credentials or HOME are inherited implicitly.
    for (target, source) in &config.env {
        let value = std::env::var_os(source)
            .ok_or_else(|| Error::Configuration("外部Agent显式环境引用缺失".into()))?;
        command.env(target, value);
    }
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn()?;
    let pid = child
        .id()
        .ok_or_else(|| Error::Protocol("子进程无PID".into()))?;
    let lease = match magumu_agent::resources::external_child(&application, input.run, pid).await {
        Ok(lease) => lease,
        Err(error) => {
            let _ = child.start_kill();
            child.wait().await?;
            return Err(error);
        }
    };
    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    // Drain private stderr without retaining arbitrary secrets or unbounded text.
    let drain = tokio::task::spawn_local(async move {
        let mut buffer = [0_u8; 4096];
        loop {
            match stderr.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    });
    let transport = acp::ByteStreams::new(
        stdin.compat_write(),
        crate::transport::LimitedRead::strict(stdout.compat()),
    );
    let result = crate::remote::run(context, input, observer, transport).await;
    let cleaned = terminate(lease, &mut child, pid).await;
    let _ = drain.await;
    result.and(cleaned)
}

async fn terminate(
    lease: magumu_agent::resources::ExternalChild,
    child: &mut tokio::process::Child,
    pid: u32,
) -> Result<()> {
    #[cfg(unix)]
    {
        // argv-created process group is this connection's ownership boundary.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        let status = tokio::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await?;
        if !status.success() {
            child.start_kill()?;
        }
    }
    let _ = child.start_kill();
    lease.reap(child).await?;
    Ok(())
}
