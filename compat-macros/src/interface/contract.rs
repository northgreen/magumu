//! 根身份不展开方法；完整契约才遍历 DTO 和方法描述
use proc_macro2::TokenStream;
use quote::quote;

use super::parse::Identity;

pub(super) fn identity(identity: &Identity) -> TokenStream {
    let Identity {
        namespace,
        name,
        version,
    } = identity;
    quote! {
        ::composition_compat::InterfaceId {
            namespace: #namespace.into(), name: #name.into(), major: #version
        }
    }
}

pub(super) fn declarations(
    identity: &Identity,
    descriptions: &[TokenStream],
    portable_descriptions: &[TokenStream],
) -> TokenStream {
    let root = self::identity(identity);
    let full = contract(quote!(contract), &root, descriptions);
    let portable = contract(quote!(portable_contract), &root, portable_descriptions);
    // ObjectRef<T>::shape 仅查询 interface_id；若改为 T::contract 会无限展开自引用对象
    quote! {
        fn interface_id() -> ::composition_compat::InterfaceId { #root }
        #portable
        #full
    }
}

fn contract(name: TokenStream, root: &TokenStream, descriptions: &[TokenStream]) -> TokenStream {
    quote! {
        fn #name() -> ::composition_compat::Contract {
            let mut types = ::std::collections::BTreeMap::new();
            let methods = ::std::collections::BTreeMap::from([#(#descriptions),*]);
            ::composition_compat::Contract { interface: #root, types, methods }
        }
    }
}
