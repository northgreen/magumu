//! 宏诊断直接验证syn输入，不靠生成失败的宿主工程掩盖错误
use crate::interface::expand as interface;
use quote::quote;
use syn::{ItemImpl, parse_quote};
fn expand(item: ItemImpl) -> syn::Result<proc_macro2::TokenStream> {
    interface(quote!(namespace = "test", name = "api", version = 1), item)
}
#[test]
fn duplicate_wire_methods_are_rejected() {
    let error = expand(parse_quote! {
        impl Service {
            #[component_method(name="same")]
            pub fn first(&self) -> Result<()> { Ok(()) }
            #[component_method(name="same")]
            pub fn second(&self) -> Result<()> { Ok(()) }
        }
    })
    .unwrap_err();
    assert!(error.to_string().contains("重复"));
}
#[test]
fn unsupported_receivers_generics_and_method_options_are_rejected() {
    for item in [
        parse_quote! { impl Service { pub fn in_context(&self) -> Result<()> { Ok(()) } } },
        parse_quote! { impl Service { pub fn call(&self) -> bool { true } } },
        parse_quote! { impl Service { pub fn call(&mut self) -> Result<()> { Ok(()) } } },
        parse_quote! { impl Service { pub fn call<T>(&self, value:T) -> Result<()> { Ok(()) } } },
        parse_quote! { impl Service { #[component_method(other="call")] pub fn call(&self) -> Result<()> { Ok(()) } } },
        parse_quote! { impl Service { #[component_method(name="bad/name")] pub fn call(&self) -> Result<()> { Ok(()) } } },
    ] {
        assert!(expand(item).is_err());
    }
}
#[test]
fn zero_interface_version_is_rejected() {
    let item = parse_quote! { impl Service { pub fn call(&self) -> Result<()> { Ok(()) } } };
    assert!(interface(quote!(namespace = "test", name = "api", version = 0), item).is_err());
}
