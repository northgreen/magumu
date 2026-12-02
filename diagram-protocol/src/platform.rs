//! 平台隔离仅持有worker的资源；不修改宿主限额，不经shell启动
#[cfg(windows)]
#[path = "windows.rs"]
mod windows;
#[cfg(windows)]
pub use windows::Isolation;

#[cfg(not(windows))]
/// 非 Windows 的宿主侧占位守卫；Unix 限额由 worker 自己设置
pub struct Isolation;
#[cfg(not(windows))]
impl Isolation {
    /// 不修改子进程；调用方仍须在取消或超时时 kill 并 wait 回收
    pub fn attach(_: &std::process::Child) -> std::io::Result<Self> {
        Ok(Self)
    }
}

/// worker在读取不可信源码前降低自身地址空间和CPU预算
///
/// 仅能在独立 worker 调用，失败返回 OS 错误；已降低的限额不会回滚
#[cfg(unix)]
pub fn limits() -> std::io::Result<()> {
    for (resource, amount) in
        [(libc::RLIMIT_AS, 192 * 1024 * 1024), (libc::RLIMIT_CPU, 1)]
    {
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
/// Windows 限额由父进程绑定 Job 实施，此处不改变当前进程
pub fn limits() -> std::io::Result<()> {
    // 父进程先将worker加入Job，再发送协议与源码；未收到输入不能进入布局
    Ok(())
}
#[cfg(windows)]
pub use windows::check_limits as verify_attachment;
#[cfg(not(any(unix, windows)))]
/// 没有隔离实现的平台显式返回 Unsupported，不允许无预算布局
pub fn limits() -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "此平台没有图表进程隔离后端",
    ))
}
