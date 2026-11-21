//! 版本化 C ABI 原生组件；只交换字节消息和不透明实例，Rust ABI 不跨库
pub mod abi;
pub mod codec;
mod loader;
mod portable;
pub mod sdk;
pub mod typed;
pub use composition_compat::native_interface;
mod wire;
pub use loader::NativeLibrary;
pub use wire::{Capability, Wire};
