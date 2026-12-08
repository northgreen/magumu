//! 可移植 DTO 的字段证明与值转换分离，普通本地 DTO 不受影响。
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, parse_quote};

pub fn expand(input: DeriveInput) -> syn::Result<TokenStream> {
    let fields: Vec<_> = match &input.data {
        Data::Struct(data) => data.fields.iter().collect(),
        Data::Enum(data) => data
            .variants
            .iter()
            .flat_map(|variant| variant.fields.iter())
            .collect(),
        Data::Union(_) => {
            return Err(syn::Error::new_spanned(
                &input.ident,
                "union 不能证明为 PortableValue",
            ));
        }
    };
    let mut generics = input.generics.clone();
    for parameter in generics.type_params_mut() {
        parameter
            .bounds
            .push(parse_quote!(::composition_compat::PortableValue));
    }
    let types = fields.iter().map(|field| &field.ty);
    let name = &input.ident;
    let (impl_g, type_g, where_c) = generics.split_for_impl();
    Ok(quote! {
        impl #impl_g ::composition_compat::PortableValue
            for #name #type_g #where_c {
            fn __check_portable_fields() {
                fn check<T: ::composition_compat::PortableValue>() {}
                // 在已建立 Self 证明后检查字段，递归 DTO 不形成 where 环。
                #(check::<#types>();)*
            }
        }
    })
}
