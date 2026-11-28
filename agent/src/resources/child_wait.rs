//! 回收前读取内核终态；waitid的WNOWAIT保留PID，避免采样间隙丢CPU。
use super::*;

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
async fn record(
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
    let client = ResourceBudgetClient::new(object, scope.context()).map_err(bridge)?;
    let result = client.finish_child(run, pid, cpu).await.map_err(bridge);
    let closed = scope.close().await.map_err(bridge);
    result.and(closed)
}
#[cfg(target_os = "linux")]
async fn terminal_cpu(pid: u32) -> Option<u64> {
    loop {
        match exited(pid) {
            Ok(true) => {
                return tokio::task::spawn_blocking(move || super::process::terminal_cpu(pid))
                    .await
                    .ok()
                    .flatten();
            }
            Ok(false) => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
            Err(_) => return None,
        }
    }
}
#[cfg(target_os = "linux")]
fn exited(pid: u32) -> std::io::Result<bool> {
    let mut information = std::mem::MaybeUninit::<nix::libc::siginfo_t>::zeroed();
    // WNOWAIT仅观察本工具的子进程，所有权与实际reap仍由Tokio Child持有。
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
    Ok(unsafe { information.assume_init().si_pid() } != 0)
}
#[cfg(not(target_os = "linux"))]
async fn terminal_cpu(_: u32) -> Option<u64> {
    None
}
