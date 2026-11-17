//! 输出字节仅在 writer 调用期间有效；分配者始终释放自己的内存
use std::ffi::c_void;
pub const ABI_VERSION: u32 = 1;
pub type Writer = unsafe extern "C" fn(*mut c_void, *const u8, usize);
#[repr(C)]
pub struct NativeApi {
    pub version: u32,
    pub create: unsafe extern "C" fn() -> *mut c_void,
    pub step: unsafe extern "C" fn(*mut c_void, *const u8, usize, Writer, *mut c_void) -> i32,
    pub destroy: unsafe extern "C" fn(*mut c_void),
}
pub type Entry = unsafe extern "C" fn() -> *const NativeApi;
