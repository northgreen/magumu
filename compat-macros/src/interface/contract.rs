//! 根身份不展开方法；完整契约才遍历 DTO 和方法描述
use proc_macro2::TokenStream;
use quote::quote;

use super::parse::Identity;

pub(super) fn identity(identity: &Identity) -> TokenStream {
    let Identity {
        namespace,
        name,
        version,
        ..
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
    let full =
        contract(quote!(contract), &root, descriptions, !identity.portable);
    let portable = contract(
        quote!(portable_contract),
        &root,
        portable_descriptions,
        false,
    );
    if identity.portable {
        return quote! {
            fn interface_id() -> ::composition_compat::InterfaceId { #root }
            #portable
            #full
        };
    }
    // ObjectRef<T>::shape 仅查询 interface_id；若改为 T::contract 会无限展开自引用对象
    quote! {
        fn interface_id() -> ::composition_compat::InterfaceId {
            #root
        }
        fn contract_descriptor()
            -> ::composition_compat::Result<::composition_compat::ContractDescriptor>
        {
            static DESCRIPTOR:
                ::std::sync::OnceLock<::composition_compat::ContractDescriptor> =
                ::std::sync::OnceLock::new();
            if let Some(value) = DESCRIPTOR.get() {
                return Ok(value.clone());
            }
            let descriptor =
                ::composition_compat::ContractDescriptor::new(Self::contract())?;
            let _ = DESCRIPTOR.set(descriptor);
            Ok(DESCRIPTOR.get().unwrap().clone())
        }
        fn contract_descriptor_at(interface: ::composition_compat::InterfaceId)
            -> ::composition_compat::Result<::composition_compat::ContractDescriptor>
        {
            if interface == Self::interface_id() {
                return Self::contract_descriptor();
            }
            // 运行时身份必须各自验证完整指纹；有界缓存只保存描述，绝不保存能力。
            static DESCRIPTIONS: ::std::sync::Mutex<Vec<(
                ::composition_compat::InterfaceId,
                ::composition_compat::ContractDescriptor,
            )>> = ::std::sync::Mutex::new(Vec::new());
            {
                let cache = DESCRIPTIONS.lock().unwrap_or_else(|error| error.into_inner());
                if let Some((_, value)) = cache.iter().find(|(id, _)| id == &interface) {
                    return Ok(value.clone());
                }
            }
            let value = ::composition_compat::ContractDescriptor::new(
                Self::contract_at(interface.clone()),
            )?;
            let mut cache = DESCRIPTIONS.lock().unwrap_or_else(|error| error.into_inner());
            if cache.len() < 64 {
                cache.push((interface, value.clone()));
            }
            Ok(value)
        }
        fn contract_fingerprint()
            -> ::composition_compat::Result<::std::borrow::Cow<'static, str>>
        {
            // 每个生成的固定接口独占缓存；只发布成功结果，不缓存对象或权限
            static FINGERPRINT: ::std::sync::OnceLock<String> = ::std::sync::OnceLock::new();
            if let Some(value) = FINGERPRINT.get() {
                return Ok(::std::borrow::Cow::Borrowed(value));
            }
            let value = Self::contract_descriptor()?.fingerprint().to_owned();
            let _ = FINGERPRINT.set(value);
            Ok(::std::borrow::Cow::Borrowed(FINGERPRINT.get().unwrap()))
        }
        #portable
        #full
    }
}

fn contract(
    name: TokenStream,
    root: &TokenStream,
    descriptions: &[TokenStream],
    cached: bool,
) -> TokenStream {
    let build = quote! {
        let mut types = ::std::collections::BTreeMap::new();
        let methods = ::std::collections::BTreeMap::from([#(#descriptions),*]);
        ::composition_compat::Contract { interface: #root, types, methods }
    };
    // portable描述可能来自可卸载映像；Rust静态堆值没有卸载析构，不能在这里常驻缓存。
    if !cached {
        return quote! { fn #name() -> ::composition_compat::Contract { #build } };
    }
    quote! {
        fn #name() -> ::composition_compat::Contract {
            static DESCRIPTION:
                ::std::sync::OnceLock<::composition_compat::Contract> =
                ::std::sync::OnceLock::new();
            DESCRIPTION.get_or_init(|| {
                #build
            }).clone()
        }
    }
}
