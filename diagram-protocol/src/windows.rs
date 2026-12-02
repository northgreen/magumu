//! Job在stdin放行前绑定worker；句柄不继承，关闭即终止整个Job
use std::{io, os::windows::io::AsRawHandle};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW,
        JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, QueryInformationJobObject,
        SetInformationJobObject,
    },
};

/// 独占 Job 句柄；释放会终止 Job 内进程，但宿主仍须 wait 回收 Child
pub struct Isolation(HANDLE);
impl Isolation {
    /// 创建带内存上限及 kill-on-close 的 Job，再将 child 绑定其中
    ///
    /// 调用前不能发送源码；任一 OS 操作失败返回原错误并关闭已建句柄。
    /// 成功后须保留守卫至进程结束，失败路径由宿主终止并回收 child
    pub fn attach(child: &std::process::Child) -> io::Result<Self> {
        // SAFETY:空安全描述符和名字创建匿名、不继承的Job；所有权立即移入RAII
        let handle =
            unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = Self(handle);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                | JOB_OBJECT_LIMIT_PROCESS_MEMORY
                | JOB_OBJECT_LIMIT_JOB_MEMORY;
        limits.ProcessMemoryLimit = 192 * 1024 * 1024;
        limits.JobMemoryLimit = 192 * 1024 * 1024;
        // SAFETY:结构类型/长度匹配API；child句柄在调用期间由Child持有
        let configured = unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&limits) as u32,
            )
        };
        if configured == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY:Job与child句柄有效；失败时父进程不会发送任何源码
        if unsafe { AssignProcessToJobObject(job.0, child.as_raw_handle()) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }
}
impl Drop for Isolation {
    fn drop(&mut self) {
        // SAFETY:唯一拥有的Job句柄只关闭一次，触发kill-on-close
        unsafe { CloseHandle(self.0) };
    }
}

/// 在读完握手后检查当前Job，拒绝绕过父进程单独运行的无预算worker
///
/// 查询失败返回 OS 错误，缺少必要标志或内存限制返回 PermissionDenied
pub fn check_limits() -> io::Result<()> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    // SAFETY:NULL表示本进程所属Job；输出缓冲区及长度匹配结构定义
    let queried = unsafe {
        QueryInformationJobObject(
            std::ptr::null_mut(),
            JobObjectExtendedLimitInformation,
            (&mut limits as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of_val(&limits) as u32,
            std::ptr::null_mut(),
        )
    };
    if queried == 0 {
        return Err(io::Error::last_os_error());
    }
    let required = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        | JOB_OBJECT_LIMIT_PROCESS_MEMORY
        | JOB_OBJECT_LIMIT_JOB_MEMORY;
    if limits.BasicLimitInformation.LimitFlags & required != required
        || limits.ProcessMemoryLimit == 0
        || limits.ProcessMemoryLimit > 192 * 1024 * 1024
        || limits.JobMemoryLimit == 0
        || limits.JobMemoryLimit > 192 * 1024 * 1024
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "图表worker缺少Job内存预算",
        ));
    }
    Ok(())
}
