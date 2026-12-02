//! 宿主与可信动态模块之间的 C ABI 函数表，不传递 Rust 容器或 future
//!
//! 输入只在 step 内借用，输出只在 writer 内借用；两端立即复制需要保留的字节，
//! 始终由分配方释放内存。实例与表指针的有效期均不得超过动态库代码租约
use std::ffi::c_void;
/// 当前函数表与消息封包共同使用的版本；加载器拒绝其他版本
pub const ABI_VERSION: u32 = 2;
/// 同步输出回调：每次成功 step 恰好调用一次，不得保存字节或 user 指针
///
/// # Safety
/// 调用者须提供在回调期间有效的连续 length 字节及宿主签发的 user 指针；
/// 实现者不得跨 ABI 展开 panic，且只能在该次回调期间借用输入
pub type Writer = unsafe extern "C" fn(*mut c_void, *const u8, usize);
/// 模块入口返回的只读函数表，必须在整段代码租约内保持地址和内容稳定
///
/// create 不产生外部副作用；step 非阻塞轮询；destroy 释放实例本地资源。
/// 所有函数均不得让 panic 跨越 C ABI，也不得把实例移到其他线程
#[repr(C)]
pub struct NativeApi {
    /// 在使用其余字段前核对的 ABI 版本
    pub version: u32,
    /// 创建模块所有的独占实例，失败返回空指针；成功实例由同表 destroy 回收
    pub create: unsafe extern "C" fn() -> *mut c_void,
    /// 借用实例与输入，成功返回 0 并同步输出完整帧；非 0 表示 ABI 故障
    pub step: unsafe extern "C" fn(
        *mut c_void,
        *const u8,
        usize,
        Writer,
        *mut c_void,
    ) -> i32,
    /// 恰好销毁一次 create 返回的实例；调用前必须排空对该实例的访问
    pub destroy: unsafe extern "C" fn(*mut c_void),
}
/// `composition_module_v2` 的入口类型；返回指针只在动态库加载期间有效
///
/// # Safety
/// 仅可调用可信库的入口，并在读取或使用返回表期间保留库句柄。
/// 空指针表示无可用函数表；非空指针须满足 [`NativeApi`] 的全部约束
pub type Entry = unsafe extern "C" fn() -> *const NativeApi;
