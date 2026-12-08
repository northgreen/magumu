//! DTO 派生流水线：身份校验 → 数据形状/转换片段 → trait 装配
mod enumeration;
mod fields;
mod record;

use proc_macro2::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, parse_quote};

/// 三段代码共享同一字段模型，避免描述和转换各自解释 wire 结构
pub(super) struct ValueFragments {
    shape: TokenStream,
    encode: TokenStream,
    decode: TokenStream,
}

pub(crate) fn expand(input: DeriveInput) -> syn::Result<TokenStream> {
    let type_name = crate::value_identity::type_name(&input)?;
    let fragments = match &input.data {
        Data::Struct(data) => record::generate(&input.ident, &type_name, data),
        Data::Enum(data) => {
            enumeration::generate(&input.ident, &type_name, data)
        }
        Data::Union(_) => {
            return Err(syn::Error::new_spanned(
                &input.ident,
                "union 不能自动导出",
            ));
        }
    };
    Ok(implementation(&input, &type_name, fragments))
}

fn implementation(
    input: &DeriveInput,
    type_name: &TokenStream,
    fragments: ValueFragments,
) -> TokenStream {
    let name = &input.ident;
    let mut generics = input.generics.clone();
    // 类型变量必须支持同一 Value 协议；生命周期/const 参数及原 where 子句不变
    for parameter in generics.type_params_mut() {
        parameter
            .bounds
            .push(parse_quote!(::composition_compat::ComponentValue));
    }
    let (impl_g, type_g, where_c) = generics.split_for_impl();
    let ValueFragments {
        shape,
        encode,
        decode,
    } = fragments;
    let descriptor = descriptor(type_name, &shape);
    quote! {
        impl #impl_g ::composition_compat::ComponentValue for #name #type_g #where_c {
            fn shape(
                types: &mut ::std::collections::BTreeMap<String, ::composition_compat::Shape>
            ) -> ::composition_compat::Shape {
                #descriptor
            }
            fn into_value(self) -> ::composition_compat::Result<::composition_compat::Value> {
                #encode
            }
            fn from_value(
                value: ::composition_compat::Value
            ) -> ::composition_compat::Result<Self> {
                #decode
            }
        }
    }
}

fn descriptor(type_name: &TokenStream, shape: &TokenStream) -> TokenStream {
    // 先登记占位再展开字段，递归 DTO 再次遇到自身时只返回 Ref
    // 稳定 DTO 使用显式 name/vN；默认泛型实例保留完整 Rust 类型身份
    quote! {
        let name = (#type_name).to_owned();
        if !types.contains_key(&name) {
            types.insert(name.clone(), ::composition_compat::Shape::Null);
            let shape = #shape;
            types.insert(name.clone(), shape);
        }
        ::composition_compat::Shape::Ref(name)
    }
}
