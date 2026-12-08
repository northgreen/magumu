//! 平台线程边界：调用者不能初始化模块私有的 std 线程 TLS

#[cfg(unix)]
pub(super) struct Thread(libc::pthread_t);

#[cfg(unix)]
impl Thread {
    pub(super) fn spawn(
        compute: impl FnOnce() + Send + 'static,
    ) -> std::io::Result<Self> {
        // 双层 Box 为 C 入口提供薄指针；成功后仅入口拥有闭包，失败时回收。
        let task: Box<Box<dyn FnOnce() + Send>> = Box::new(Box::new(compute));
        let raw = Box::into_raw(task);
        let mut thread = std::mem::MaybeUninit::uninit();
        // SAFETY: 默认属性创建 joinable 线程，raw 在入口或失败分支唯一回收。
        let error = unsafe {
            libc::pthread_create(
                thread.as_mut_ptr(),
                std::ptr::null(),
                entry,
                raw.cast(),
            )
        };
        if error != 0 {
            // SAFETY: pthread_create 失败，入口未接管 raw。
            drop(unsafe { Box::from_raw(raw) });
            return Err(std::io::Error::from_raw_os_error(error));
        }
        // SAFETY: 创建成功已初始化 pthread_t。
        Ok(Self(unsafe { thread.assume_init() }))
    }

    pub(super) fn join(self) {
        // SAFETY: 句柄唯一拥有且从不 detach，join 返回前 TLS 析构也已结束。
        let error = unsafe { libc::pthread_join(self.0, std::ptr::null_mut()) };
        // join 失败时不能允许卸载仍在执行的模块。
        if error != 0 {
            std::process::abort();
        }
    }
}

#[cfg(unix)]
extern "C" fn entry(raw: *mut libc::c_void) -> *mut libc::c_void {
    // SAFETY: spawn 转移的薄指针只由该入口恢复一次。
    let task = unsafe { Box::from_raw(raw.cast::<Box<dyn FnOnce() + Send>>()) };
    // 业务计算在上层 catch_unwind；其余 panic 不能越过 C ABI 边界。
    task();
    std::ptr::null_mut()
}

#[cfg(not(unix))]
pub(super) struct Thread(std::thread::JoinHandle<()>);

#[cfg(not(unix))]
impl Thread {
    pub(super) fn spawn(
        compute: impl FnOnce() + Send + 'static,
    ) -> std::io::Result<Self> {
        std::thread::Builder::new()
            .name("tool-presentation".into())
            .spawn(compute)
            .map(Self)
    }

    pub(super) fn join(self) {
        let _ = self.0.join();
    }
}
