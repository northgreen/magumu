//! 同步Windows句柄的受管IO线程；停止后反复取消在途IO并等待真实join。
//! 此文件仅依赖std，可用WinGNU独立编译平台管道测试。
use std::{
    fs::File,
    io::{self, Read, Write},
    os::windows::io::{AsRawHandle, FromRawHandle, RawHandle},
    sync::{Arc, Condvar, Mutex},
    task::{Context, Poll, Waker},
    thread::{self, JoinHandle},
    time::Duration,
};

// SAFETY: 以下函数只接受调用方提供的有效进程与句柄；参数和调用时机由本模块核对。
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> RawHandle;
    fn GetStdHandle(kind: u32) -> RawHandle;
    fn DuplicateHandle(
        source: RawHandle,
        handle: RawHandle,
        target: RawHandle,
        copy: *mut RawHandle,
        access: u32,
        inherit: i32,
        options: u32,
    ) -> i32;
    fn CancelSynchronousIo(thread: RawHandle) -> i32;
}

/// 每次请求拥有自己的字节；工作线程从不引用调用栈或AsyncRead缓冲区。
pub enum Request {
    Read,
    Write(Vec<u8>),
}
/// 文件IO的真实完成回执。
pub enum Completed {
    Read(Vec<u8>),
    Written(usize),
}
struct State {
    request: Option<Request>,
    completed: Option<io::Result<Completed>>,
    busy: bool,
    stopping: bool,
    waker: Option<Waker>,
}
struct Shared {
    state: Mutex<State>,
    ready: Condvar,
}
/// 句柄所有权在线程内；线程句柄只用于取消与真实join。
pub struct Worker {
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}
impl Worker {
    /// 仅复制标准句柄，不接管或关闭进程原标准句柄。
    pub fn standard(input: bool) -> io::Result<Arc<Self>> {
        let kind = if input { -10_i32 } else { -11_i32 } as u32;
        // SAFETY: 复制本进程标准句柄，关闭责任转交新File。
        let file = unsafe {
            let original = GetStdHandle(kind);
            if original.is_null() || original as isize == -1 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "ACP标准句柄缺失",
                ));
            }
            let process = GetCurrentProcess();
            let mut duplicate = std::ptr::null_mut();
            if DuplicateHandle(
                process,
                original,
                process,
                &mut duplicate,
                0,
                0,
                2,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            File::from_raw_handle(duplicate)
        };
        Self::new(file)
    }
    pub fn new(file: File) -> io::Result<Arc<Self>> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                request: None,
                completed: None,
                busy: false,
                stopping: false,
                waker: None,
            }),
            ready: Condvar::new(),
        });
        let state = shared.clone();
        let thread = thread::Builder::new()
            .name("acp-stdio-io".into())
            .spawn(move || run(file, state))?;
        Ok(Arc::new(Self {
            shared,
            thread: Mutex::new(Some(thread)),
        }))
    }
    /// 只在空闲时建立一次请求；Future超时不会遗失在途缓冲区。
    pub fn poll(
        &self,
        cx: &mut Context<'_>,
        request: impl FnOnce() -> Request,
    ) -> Poll<io::Result<Completed>> {
        let mut state = self.shared.state.lock().unwrap();
        if let Some(result) = state.completed.take() {
            state.busy = false;
            return Poll::Ready(result);
        }
        if state.stopping {
            return Poll::Ready(Err(io::ErrorKind::Interrupted.into()));
        }
        state.waker = Some(cx.waker().clone());
        if !state.busy {
            state.busy = true;
            state.request = Some(request());
            self.shared.ready.notify_one();
        }
        Poll::Pending
    }
    pub fn stop(&self) {
        self.shared.state.lock().unwrap().stopping = true;
        self.shared.ready.notify_all();
    }
    /// ERROR_NOT_FOUND表示本瞬间没有在途IO；关闭驱动会继续重试，覆盖提交竞态。
    pub fn cancel(&self) -> io::Result<()> {
        let thread = self.thread.lock().unwrap();
        let Some(thread) = thread.as_ref() else {
            return Ok(());
        };
        if thread.is_finished() {
            return Ok(());
        }
        // SAFETY: JoinHandle仍持有工作线程句柄，只取消该线程的同步IO。
        if unsafe { CancelSynchronousIo(thread.as_raw_handle()) } != 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(1168) {
            Ok(())
        } else {
            Err(error)
        }
    }
    /// 只有线程真实完成才取走句柄；关闭方不能用取消成功冒充回收。
    pub fn try_join(&self) -> Option<io::Result<()>> {
        let mut thread = self.thread.lock().unwrap();
        let Some(handle) = thread.as_ref() else {
            return Some(Ok(()));
        };
        if !handle.is_finished() {
            return None;
        }
        Some(
            thread
                .take()
                .unwrap()
                .join()
                .map_err(|_| io::Error::other("ACP标准IO线程崩溃")),
        )
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        // 正常路径由异步owner驱动join；异常装配/Drop仍回收线程及复制句柄。
        self.stop();
        loop {
            let _ = self.cancel();
            if self.try_join().is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
    }
}
fn run(mut file: File, shared: Arc<Shared>) {
    loop {
        let request = {
            let mut state = shared.state.lock().unwrap();
            while state.request.is_none() && !state.stopping {
                state = shared.ready.wait(state).unwrap();
            }
            if state.stopping {
                break;
            }
            state.request.take().unwrap()
        };
        let result = perform(&mut file, request);
        let wake = {
            let mut state = shared.state.lock().unwrap();
            state.completed = Some(result);
            state.waker.take()
        };
        if let Some(waker) = wake {
            waker.wake();
        }
    }
}
fn perform(file: &mut File, request: Request) -> io::Result<Completed> {
    match request {
        Request::Read => {
            let mut bytes = vec![0; 65536];
            let count = match file.read(&mut bytes) {
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => 0,
                Err(error) => return Err(error),
            };
            bytes.truncate(count);
            Ok(Completed::Read(bytes))
        }
        Request::Write(bytes) => file.write(&bytes).map(Completed::Written),
    }
}

#[cfg(test)]
#[path = "windows_worker/tests.rs"]
mod tests;
