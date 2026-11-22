//! 类型化客户端只封装已验证句柄与本次 caller，不重新查目录或更换代码 owner
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Ident, Type};

use super::method::Method;

pub(super) fn method(method: &Method<'_>) -> TokenStream {
    let Method {
        name,
        label,
        bindings,
        types,
        output,
        ..
    } = method;
    quote! {
        pub async fn #name(&self, #(#bindings: #types),*) -> ::composition_compat::Result<#output> {
            let output = self.object.invoke(
                &self.context,
                #label,
                vec![#(::composition_compat::ComponentValue::into_value(#bindings)?),*]
            ).await?;
            <#output as ::composition_compat::ComponentValue>::from_value(output)
        }
    }
}

pub(super) fn declaration(client: &Ident, ty: &Type, methods: &[TokenStream]) -> TokenStream {
    let constructors = constructors(ty);
    let binding = binding(client, ty);
    quote! {
        #[derive(Clone)]
        pub struct #client {
            object: ::composition_compat::Object,
            context: ::composition_compat::GuestContext,
        }
        impl #client {
            /// 复用已验证的对象身份，显式使用本次实际调用者的资源上下文
            pub fn in_context(&self, context: ::composition_compat::GuestContext) -> Self {
                Self { object: self.object.clone(), context }
            }
            #constructors
            #(#methods)*
        }
        #binding
    }
}

fn constructors(ty: &Type) -> TokenStream {
    quote! {
        pub fn new_at(
            object: ::composition_compat::Object,
            context: ::composition_compat::GuestContext,
            interface: ::composition_compat::InterfaceId
        ) -> ::composition_compat::Result<Self> {
            if interface == <#ty as ::composition_compat::ExportObject>::interface_id() {
                return Self::new(object, context);
            }
            let expected = <#ty as ::composition_compat::ExportObject>::contract_descriptor_at(interface)?;
            if object.fingerprint() != expected.fingerprint() {
                return Err(::composition_compat::Error::ContractMismatch(
                    "typed client identity".into()
                ));
            }
            Ok(Self { object, context })
        }
        pub fn new(
            object: ::composition_compat::Object,
            context: ::composition_compat::GuestContext
        ) -> ::composition_compat::Result<Self> {
            let expected = <#ty as ::composition_compat::ExportObject>::contract_fingerprint()?;
            if object.fingerprint() != expected.as_ref() {
                return Err(::composition_compat::Error::ContractMismatch(
                    "typed client".into()
                ));
            }
            Ok(Self { object, context })
        }
    }
}

fn binding(client: &Ident, ty: &Type) -> TokenStream {
    quote! {
        impl ::composition_compat::ClientBinding for #client {
            fn contract_at(interface: ::composition_compat::InterfaceId) -> ::composition_compat::Contract {
                <#ty as ::composition_compat::ExportObject>::contract_at(interface)
            }
            fn interface_id() -> ::composition_compat::InterfaceId {
                <#ty as ::composition_compat::ExportObject>::interface_id()
            }
            fn bind(
                object: ::composition_compat::Object,
                context: ::composition_compat::GuestContext,
                interface: ::composition_compat::InterfaceId
            ) -> ::composition_compat::Result<Self> {
                Self::new_at(object, context, interface)
            }
        }
    }
}
