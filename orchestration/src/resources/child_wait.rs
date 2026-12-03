//! 回收前读取内核终态；waitid的WNOWAIT保留PID，避免采样间隙丢CPU。
use super::*;
use std::{cell::RefCell, rc::Rc};

/// 外部进程的受管登记回执；根退役也须等原Child实际reap后核销责任。
pub struct ExternalChild {
    scope: composition_host::Scope,
    finished: tokio::sync::oneshot::Sender<Option<u64>>,
}

/// 登记真实spawn，同时在持有资源依赖的作用域保存清理义务。
pub async fn external_child(
    application: &crate::Application,
    run: crate::Id,
    pid: u32,
) -> crate::Result<ExternalChild> {
    use composition_compat::{Effect, Value};
    let scope = application
        .scope("external-child", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let object = scope.require(INTERFACE).await.map_err(bridge)?;
    let client = ResourceBudgetClient::new(object.clone(), scope.context())
        .map_err(bridge)?;
    client.child(run, pid).await.map_err(bridge)?;
    let (finished, receiver) = tokio::sync::oneshot::channel();
    let receiver = Rc::new(RefCell::new(Some(receiver)));
    let endpoint = application
        .executor()
        .endpoint(move |_, _| {
            let receiver = receiver.borrow_mut().take();
            let object = object.clone();
            Box::pin(async move {
                let receiver =
                    receiver.ok_or(composition_compat::Error::Closed)?;
                Ok(Effect::new(
                    Value::Null,
                    Box::new(move |cleanup| {
                        Box::pin(async move {
                            // 正常调用上下文可能已撤销；沿原依赖的cleanup上下文核销。
                            let cpu = receiver.await.map_err(|_| {
                                composition_compat::Error::Closed
                            })?;
                            ResourceBudgetClient::new(object, cleanup)?
                                .finish_child(run, pid, cpu)
                                .await
                        })
                    }),
                ))
            })
        })
        .map_err(bridge)?;
    scope
        .context()
        .invoke(endpoint, Value::Null)
        .await
        .map_err(bridge)?;
    Ok(ExternalChild { scope, finished })
}

impl ExternalChild {
    /// 等待原Child退出，再唤醒清理回执；返回前排空资源核销与作用域。
    pub async fn reap(
        self,
        child: &mut tokio::process::Child,
    ) -> crate::Result<std::process::ExitStatus> {
        let cpu = match child.id() {
            Some(pid) => terminal_cpu(pid).await,
            None => None,
        };
        let status = child.wait().await;
        let _ = self.finished.send(cpu);
        let closed = self.scope.close().await.map_err(bridge);
        let status = status?;
        closed?;
        Ok(status)
    }
}

/// 等待并回收真实工具进程；终态事实与scope清理都在结果交付前完成。
pub(crate) async fn wait_child(
    application: &crate::Application,
    run: crate::Id,
    child: &mut tokio::process::Child,
) -> crate::Result<std::process::ExitStatus> {
    let pid = child.id();
    let cpu = match pid {
        Some(pid) => terminal_cpu(pid).await,
        None => None,
    };
    // 即使记账失败也先排空真实子进程，保留已接受执行的回收义务。
    let status = child.wait().await;
    let recorded = match pid {
        Some(pid) => record(application, run, pid, cpu).await,
        None => Ok(()),
    };
    let status = status?;
    recorded?;
    Ok(status)
}
pub(crate) async fn record(
    application: &crate::Application,
    run: crate::Id,
    pid: u32,
    cpu: Option<u64>,
) -> crate::Result<()> {
    if application.interfaces().describe(INTERFACE).is_err() {
        return Ok(());
    }
    let scope = application
        .scope("resource-child-finish", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let object = scope.require(INTERFACE).await.map_err(bridge)?;
    let client =
        ResourceBudgetClient::new(object, scope.context()).map_err(bridge)?;
    let result = client.finish_child(run, pid, cpu).await.map_err(bridge);
    let closed = scope.close().await.map_err(bridge);
    result.and(closed)
}
#[cfg(target_os = "linux")]
async fn terminal_cpu(pid: u32) -> Option<u64> {
    loop {
        match exited(pid) {
            Ok(true) => {
                return tokio::task::spawn_blocking(move || {
                    super::process::terminal_cpu(pid)
                })
                .await
                .ok()
                .flatten();
            }
            Ok(false) => {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await
            }
            Err(_) => return None,
        }
    }
}
#[cfg(target_os = "linux")]
fn exited(pid: u32) -> std::io::Result<bool> {
    let mut information =
        std::mem::MaybeUninit::<nix::libc::siginfo_t>::zeroed();
    // WNOWAIT仅观察本工具的子进程，所有权与实际reap仍由Tokio Child持有。
    // SAFETY: information points to writable zeroed siginfo storage and
    // waitid initializes it on success; pid names this tool's child.
    let result = unsafe {
        nix::libc::waitid(
            nix::libc::P_PID,
            pid,
            information.as_mut_ptr(),
            nix::libc::WEXITED | nix::libc::WNOWAIT | nix::libc::WNOHANG,
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // waitid成功已初始化siginfo；无已退出子进程时si_pid为零。
    // SAFETY: waitid returned success above, so the whole siginfo is
    // initialized before assume_init reads it.
    Ok(unsafe { information.assume_init().si_pid() } != 0)
}
#[cfg(not(target_os = "linux"))]
async fn terminal_cpu(_: u32) -> Option<u64> {
    None
}
