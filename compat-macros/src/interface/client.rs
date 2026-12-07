//! 类型化客户端只封装已验证句柄与本次 caller，不重新查目录或更换代码 owner
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Ident, Type};

use super::method::Method;

pub(super) fn method(
    method: &Method<'_>,
    docs: &[&syn::Attribute],
) -> TokenStream {
    let Method {
        name,
        label,
        bindings,
        types,
        output,
        ..
    } = method;
    quote! {
        #(#docs)*
        #[doc = concat!("受管调用wire方法`", #label, "`，参数和结果严格转换")]
        ///
        /// 使用当前context记账，保留撤权、契约和业务错误；取消观察不取消已接受工作
        pub async fn #name(
            &self,
            #(#bindings: #types),*
        ) -> ::composition_compat::Result<#output> {
            let output = self.object.invoke(
                &self.context,
                #label,
                vec![#(::composition_compat::ComponentValue::into_value(#bindings)?),*]
            ).await?;
            <#output as ::composition_compat::ComponentValue>::from_value(output)
        }
    }
}

pub(super) fn declaration(
    client: &Ident,
    ty: &Type,
    methods: &[TokenStream],
) -> TokenStream {
    let constructors = constructors(ty);
    let binding = binding(client, ty);
    quote! {
        /// 已核对完整指纹的对象客户端；克隆共享同一对象，不重新发现服务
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
        /// 以动态根身份核对完整契约指纹，不匹配返回ContractMismatch
        pub fn new_at(
            object: ::composition_compat::Object,
            context: ::composition_compat::GuestContext,
            interface: ::composition_compat::InterfaceId
        ) -> ::composition_compat::Result<Self> {
            if interface == <#ty as ::composition_compat::ExportObject>::interface_id() {
                return Self::new(object, context);
            }
            let expected =
                <#ty as ::composition_compat::ExportObject>::contract_descriptor_at(
                    interface,
                )?;
            if object.fingerprint() != expected.fingerprint() {
                return Err(::composition_compat::Error::ContractMismatch(
                    "typed client identity".into()
                ));
            }
            Ok(Self { object, context })
        }
        /// 按默认根身份核对完整契约指纹，context只决定调用记账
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
            fn contract_at(
                interface: ::composition_compat::InterfaceId,
            ) -> ::composition_compat::Contract {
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
