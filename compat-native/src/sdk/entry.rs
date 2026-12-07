//! ABI 输入输出与工厂导出；状态和租约提交仍由 Module 持有
use super::Module;
use crate::abi::Writer;
use std::ffi::c_void;

/// 驱动一条 ABI 请求；成功同步调用 writer 一次并返回 0
///
/// 空指针/超限返回 -1，输入解码 -2，输出编码 -3，捕获的 unwind 返回 -4。
/// 错误时没有可消费的完整输出；宿主应将实例钉住，不继续按正常状态卸载
///
/// # Safety
/// state 必须是本模块 create 生成且尚未销毁的 Module 独占指针；同一实例
/// 不能重叠或重入 step。input 指向调用期间可读的 length 字节。writer 必须
/// 遵守 Writer 合同，user 须满足该回调的要求；回调不得让 panic 跨 ABI
pub unsafe fn step(
    state: *mut c_void,
    input: *const u8,
    length: usize,
    writer: Writer,
    user: *mut c_void,
) -> i32 {
    let outcome =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if state.is_null()
                || input.is_null()
                || length > crate::codec::MAX_FRAME_BYTES
            {
                return -1;
            }
            // SAFETY: 调用者保证输入连续有效；裸切片只在本次 step 内借用
            let bytes = unsafe { std::slice::from_raw_parts(input, length) };
            let request = match crate::codec::decode(bytes) {
                Ok(v) => v,
                Err(_) => return -2,
            };
            // SAFETY: create 产生的 Module 仍存活，调用者保证没有重叠访问
            let module = unsafe { &mut *state.cast::<Module>() };
            let response = module.step(request);
            let bytes = match module.encode_response(&response) {
                Ok(v) => v,
                Err(_) => return -3,
            };
            // SAFETY: 输出 Vec 保持到同步 writer 返回，user 由宿主提供
            unsafe { writer(user, bytes.as_ptr(), bytes.len()) };
            0
        }));
    outcome.unwrap_or(-4)
}
/// 为无参数 Module 工厂导出 ABI v2 的静态函数表
///
/// 工厂不得产生外部副作用，分配的实例由同库 destroy 释放。宏捕获 unwind，
/// 但不能隔离 abort 或内存破坏；加载方仍须信任模块并维持完整代码租约
#[macro_export]
macro_rules! export_module {
    ($factory:path) => {
        unsafe extern "C" fn composition_create() -> *mut ::std::ffi::c_void {
            ::std::panic::catch_unwind(|| {
                Box::into_raw(Box::new($factory())).cast()
            })
            .unwrap_or(::std::ptr::null_mut())
        }
        unsafe extern "C" fn composition_step(
            state: *mut ::std::ffi::c_void,
            input: *const u8,
            length: usize,
            writer: $crate::abi::Writer,
            user: *mut ::std::ffi::c_void,
        ) -> i32 {
            // SAFETY: ABI 调用方负责实例独占、输入及 writer 的有效期
            unsafe { $crate::sdk::step(state, input, length, writer, user) }
        }
        unsafe extern "C" fn composition_destroy(
            state: *mut ::std::ffi::c_void,
        ) {
            let _ = ::std::panic::catch_unwind(::std::panic::AssertUnwindSafe(
                || {
                    if !state.is_null() {
                        // SAFETY: 宿主仅将 create 的原始 Box 指针销毁一次
                        unsafe {
                            drop(Box::from_raw(
                                state.cast::<$crate::sdk::Module>(),
                            ))
                        };
                    }
                },
            ));
        }
        #[unsafe(no_mangle)]
        /// 返回库生命周期内地址稳定的 ABI v2 函数表
        pub extern "C" fn composition_module_v2()
        -> *const $crate::abi::NativeApi {
            static API: $crate::abi::NativeApi = $crate::abi::NativeApi {
                version: $crate::abi::ABI_VERSION,
                create: composition_create,
                step: composition_step,
                destroy: composition_destroy,
            };
            &API
        }
    };
}
