//! 目标语言无关的过程宏入口：解析语法树，将生成交给各语义阶段
use proc_macro::TokenStream;
use syn::{DeriveInput, ItemImpl, parse_macro_input};

mod assembly;
mod interface;
mod native;
mod portable_assembly;
mod portable_value;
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
///
/// 只接受具体具名结构体，字段显式标记inject/input/state/config。
/// config字段使用`ConfigRef<T>`，本地Inputs接收`ConfigBinding<T>`；
/// portable config(identity=...)通过明确的requires能力槽接收Binder。
/// prepare固定身份和Dependency，激活才解析、调用具名初始化及导出函数；
/// 宏不执行工厂、不扩大依赖权限，也不迁移旧实例状态。
/// 未知选项、字段歧义或不完整多接口声明产生编译诊断
#[proc_macro_derive(
    Component,
    attributes(inject, input, state, config, component)
)]
pub fn derive_component(input: TokenStream) -> TokenStream {
    assembly::expand(parse_macro_input!(input as DeriveInput))
        .unwrap_or_else(|error| error.into_compile_error())
        .into()
}

/// 生成原生 SDK 导出，保留独立于本地 GuestContext 的 ABI 边界
///
/// namespace/name/version指定根身份；公开&self方法的Host参数由SDK注入，
/// 其余参数走NativeValue，EffectValue输出保留逆操作。
/// 这里只生成协议和分派，不实现ABI内存所有权或动态映像卸载
#[proc_macro_attribute]
pub fn native_interface(args: TokenStream, input: TokenStream) -> TokenStream {
    native::expand(args.into(), parse_macro_input!(input as ItemImpl))
        .unwrap_or_else(|error| error.into_compile_error())
        .into()
}

/// 生成 DTO 描述与直接 Value 转换，不经 JSON 中转
///
/// component_value(name="demo.request", version=1)为具体DTO固定名义身份；
/// 未指定时采用Rust完整类型名，泛型实例互不混淆。
/// 描述先占位再展开递归引用，转换严格核对身份、分支和字段集合。
/// 非法/重复属性及union在宏展开时失败，值范围错误留给转换边界返回
#[proc_macro_derive(ComponentValue, attributes(component_value))]
pub fn derive_value(input: TokenStream) -> TokenStream {
    value::expand(parse_macro_input!(input as DeriveInput))
        .unwrap_or_else(|error| error.into_compile_error())
        .into()
}

/// 逐字段证明 DTO 可在内置与独立模块间传输。
///
/// 与 ComponentValue 同时派生；所有结构体字段和枚举分支都须满足
/// PortableValue。类型别名及嵌套容器由 Rust trait 约束递归检查。
#[proc_macro_derive(PortableValue)]
pub fn derive_portable_value(input: TokenStream) -> TokenStream {
    portable_value::expand(parse_macro_input!(input as DeriveInput))
        .unwrap_or_else(|error| error.into_compile_error())
        .into()
}

/// 生成完整契约、本地/portable 分派及类型化客户端
///
/// 只接受具体固有impl的公开&self方法与显式Result返回；
/// GuestContext是宿主注入参数，不进入外部签名。
/// TypedEffect转换失败仍保留undo，客户端核对完整指纹并沿Object受管调用。
/// 方法doc同步复制到客户端，wire辅助属性只参与解析，不泄漏到生成方法
#[proc_macro_attribute]
pub fn component_interface(
    args: TokenStream,
    input: TokenStream,
) -> TokenStream {
    interface::expand(args.into(), parse_macro_input!(input as ItemImpl))
        .unwrap_or_else(|error| error.into_compile_error())
        .into()
}
