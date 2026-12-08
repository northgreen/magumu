//! 版本化 C ABI 原生组件；只交换字节消息和不透明实例，Rust ABI 不跨库
//!
//! sdk/typed 管模块侧分派，loader 管宿主侧实例、能力目录和代码租约；
//! codec 是两端共同的有界解析入口。所有对象属于 LocalSet，故障会保留代码
pub mod abi;
pub mod codec;
mod loader;
mod portable;
pub mod sdk;
mod shared;
pub mod typed;
pub use composition_compat::native_interface;
mod wire;
pub use loader::{NativeLibrary, WeakNativeLibrary};
pub use wire::{Capability, Wire};
