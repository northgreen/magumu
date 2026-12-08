//! 运行宿主持有发布代次的共享文件租约，卸载沿用同一内核锁。
use super::{Error, Installation};
use std::{
    fs::{File, OpenOptions},
    path::Path,
};

/// 清单内的空租约文件；其内容永远保持零字节。
pub const RUNTIME_LOCK: &str = "runtime.lock";

/// 仅由真实宿主进程持有，Application 完成关闭后随外层作用域释放。
pub struct RuntimeLease {
    _file: File,
}
impl RuntimeLease {
    /// 对实际可执行文件所在发布代次加共享锁；源码宿主返回 None。
    pub fn current() -> Result<Option<Self>, Error> {
        let installation = match Installation::current() {
            Ok(installation) => installation,
            Err(Error::NotInstalled(_)) => return Ok(None),
            Err(error) => return Err(error),
        };
        let path = installation.root().join(RUNTIME_LOCK);
        if !installation.document.files.contains_key(RUNTIME_LOCK) {
            return Err(Error::Integrity(path));
        }
        let file = open_lease(&path)?;
        let metadata = file
            .metadata()
            .map_err(|source| super::io_error(&path, source))?;
        if !metadata.is_file() || metadata.len() != 0 {
            return Err(Error::Integrity(path));
        }
        lock(&file, &path)?;
        Ok(Some(Self { _file: file }))
    }
}

fn open_lease(path: &Path) -> Result<File, Error> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // 只共享读取，保留删除拒绝直到宿主释放文件句柄。
        options.share_mode(1);
    }
    options
        .open(path)
        .map_err(|source| super::io_error(path, source))
}

#[cfg(unix)]
fn lock(file: &File, path: &Path) -> Result<(), Error> {
    use std::os::fd::AsRawFd;
    // SAFETY: 文件描述符在整个 RuntimeLease 生命周期内保持有效。
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) }
        != 0
    {
        let source = std::io::Error::last_os_error();
        if source.kind() == std::io::ErrorKind::WouldBlock {
            return Err(Error::BusyInstallation(path.into()));
        }
        return Err(super::io_error(path, source));
    }
    Ok(())
}
#[cfg(windows)]
fn lock(_: &File, _: &Path) -> Result<(), Error> {
    Ok(())
}
#[cfg(not(any(unix, windows)))]
fn lock(_: &File, path: &Path) -> Result<(), Error> {
    Err(super::io_error(
        path,
        std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "此平台尚未实现安装运行租约",
        ),
    ))
}
