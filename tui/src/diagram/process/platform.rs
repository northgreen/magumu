//! 平台隔离仅持有worker的资源；不修改宿主限额，不经shell启动
#[cfg(windows)]
#[path = "windows.rs"]
mod windows;
#[cfg(windows)]
pub(super) use windows::Isolation;

#[cfg(not(windows))]
pub(super) struct Isolation;
#[cfg(not(windows))]
impl Isolation {
    pub(super) fn attach(_: &std::process::Child) -> std::io::Result<Self> {
        Ok(Self)
    }
}

/// worker在读取不可信源码前降低自身地址空间和CPU预算
#[cfg(unix)]
pub(super) fn limits() -> std::io::Result<()> {
    for (resource, amount) in [(libc::RLIMIT_AS, 192 * 1024 * 1024), (libc::RLIMIT_CPU, 1)] {
        let limit = libc::rlimit {
            rlim_cur: amount,
            rlim_max: amount,
        };
        // SAFETY:有效局部指针；只降低当前独立worker的进程限额
        if unsafe { libc::setrlimit(resource, &limit) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}
#[cfg(windows)]
pub(super) fn limits() -> std::io::Result<()> {
    // 父进程先将worker加入Job，再发送协议与源码；未收到输入不能进入布局
    Ok(())
}
#[cfg(windows)]
pub(super) use windows::check_limits as verify_attachment;
#[cfg(not(any(unix, windows)))]
pub(super) fn limits() -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "此平台没有图表进程隔离后端",
    ))
}
