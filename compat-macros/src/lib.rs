//! 目标语言无关的过程宏入口：解析语法树，将生成交给各语义阶段
use proc_macro::TokenStream;
use syn::{DeriveInput, ItemImpl, parse_macro_input};

mod assembly;
mod interface;
mod native;
mod value;
mod value_identity;

#[cfg(test)]
mod assembly_tests;
#[cfg(test)]
mod interface_tests;
#[cfg(test)]
mod signature_tests;
#[cfg(test)]
mod value_tests;

/// 生成装配声明；准备和激活阶段由 host 的公开 API 执行
#[proc_macro_derive(Component, attributes(inject, input, component))]
pub fn derive_component(input: TokenStream) -> TokenStream {
    assembly::expand(parse_macro_input!(input as DeriveInput))
        .unwrap_or_else(|error| error.into_compile_error())
        .into()
}

/// 生成原生 SDK 导出，保留独立于本地 GuestContext 的 ABI 边界
#[proc_macro_attribute]
pub fn native_interface(args: TokenStream, input: TokenStream) -> TokenStream {
    native::expand(args.into(), parse_macro_input!(input as ItemImpl))
        .unwrap_or_else(|error| error.into_compile_error())
        .into()
}

/// 生成 DTO 描述与直接 Value 转换，不经 JSON 中转
#[proc_macro_derive(ComponentValue, attributes(component_value))]
pub fn derive_value(input: TokenStream) -> TokenStream {
    value::expand(parse_macro_input!(input as DeriveInput))
        .unwrap_or_else(|error| error.into_compile_error())
        .into()
}

/// 生成完整契约、本地/portable 分派及类型化客户端
#[proc_macro_attribute]
pub fn component_interface(args: TokenStream, input: TokenStream) -> TokenStream {
    interface::expand(args.into(), parse_macro_input!(input as ItemImpl))
        .unwrap_or_else(|error| error.into_compile_error())
        .into()
}
