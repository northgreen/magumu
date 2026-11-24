//! 显式portable接口：同一签名生成本地桥、完整中立分派与同语义客户端
use super::method::Method;
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Ident, Type};

pub(super) fn validate(method: &Method<'_>, signature: &syn::Signature) -> syn::Result<()> {
    use quote::ToTokens;
    let text = signature.to_token_stream().to_string();
    let forbidden = [
        "GuestContext",
        "TypedEffect",
        "LocalUndo",
        "ObjectRef",
        "Endpoint",
        "Host",
        "RemoteObject",
        "PublishedObject",
        "EffectValue",
    ];
    if forbidden.iter().any(|name| {
        text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .any(|word| word == *name)
    }) {
        return Err(syn::Error::new_spanned(
            signature,
            "portable接口使用CallContext/CallEffect/ServiceRef/Callback，不能混入宿主私有签名",
        ));
    }
    if method.contextual && !method.neutral {
        return Err(syn::Error::new_spanned(
            signature,
            "不支持的portable调用上下文",
        ));
    }
    Ok(())
}
pub(super) fn arm(method: &Method<'_>) -> TokenStream {
    let Method {
        label,
        name,
        call_args,
        await_call,
        effect,
        ..
    } = method;
    let decode = method.decode_arguments();
    let result = if *effect {
        quote! { Ok(result.erase()) }
    } else {
        quote! { Ok(::composition_compat::portable::CallEffect::read(
        ::composition_compat::ComponentValue::into_value(result)?)) }
    };
    quote! {
        #label => {
            #decode
            let result = self.#name(#(#call_args),*)#await_call?;
            #result
        }
    }
}
pub(super) fn implementation(ty: &Type, arms: &[TokenStream]) -> TokenStream {
    quote! {
        impl ::composition_compat::portable::PortableExport for #ty {
            fn dispatch_shared(
                self: ::std::rc::Rc<Self>,
                _context: ::composition_compat::portable::CallContext,
                method: String,
                arguments: Vec<::composition_compat::Value>,
            ) -> ::composition_compat::LocalFuture<::composition_compat::Result<
                ::composition_compat::portable::CallEffect<::composition_compat::Value>
            >> {
                Box::pin(async move {
                    match method.as_str() {
                        #(#arms,)*
                        _ => Err(::composition_compat::Error::UnknownMethod(method)),
                    }
                })
            }
        }
    }
}
pub(super) fn local(arms: &[TokenStream]) -> TokenStream {
    quote! {
        fn dispatch(&self, context: ::composition_compat::GuestContext,
            method: String, arguments: Vec<::composition_compat::Value>)
            -> ::std::pin::Pin<Box<dyn ::std::future::Future<Output =
                ::composition_compat::Result<::composition_compat::Effect>> + '_>> {
            let owner = context.clone();
            let _context = ::composition_compat::portable::CallContext::caller(context);
            Box::pin(async move {
                // 直接底层dispatch没有发布执行器；正常export走完整代码owner桥
                let result = match method.as_str() {
                    #(#arms,)*
                    _ => Err(::composition_compat::Error::UnknownMethod(method)),
                }.unwrap_or_else(|error| ::composition_compat::portable::CallEffect {
                    value: Err(error), undo: None,
                });
                let value = result.value;
                let undo = result.undo.map(|undo| Box::new(move |context| {
                    undo(::composition_compat::portable::CallContext::caller(context))
                }) as ::composition_compat::LocalUndo);
                let _ = owner;
                Ok(::composition_compat::Effect { value, undo })
            })
        }
        fn export(self: ::std::rc::Rc<Self>,
            executor: &::composition_compat::LocalExecutor,
            owner: ::composition_compat::GuestContext)
            -> ::composition_compat::Result<::composition_compat::Object> {
            let context = ::composition_compat::portable::CallContext::local(
                owner.clone(), owner, executor.clone());
            let object = context.publish(self)?;
            let ::composition_compat::Value::Object(object) = object.into_value() else {
                unreachable!("local backend");
            };
            Ok(object)
        }
        fn export_owned(self: ::std::rc::Rc<Self>,
            executor: &::composition_compat::LocalExecutor,
            owner: ::composition_compat::portable::CodeOwner,
            interface: ::composition_compat::InterfaceId)
            -> ::composition_compat::Result<::composition_compat::Object> {
            let local = executor.clone();
            ::composition_compat::Object::export_owner(executor, owner.clone(),
                Self::contract_at(interface), move |caller, method, args| {
                    let context = ::composition_compat::portable::CallContext::local_owned(
                        caller, owner.clone(), local.clone());
                    let (instance, owner, executor) = (self.clone(), owner.clone(), local.clone());
                    Box::pin(async move {
                        let effect = ::composition_compat::portable::PortableExport::dispatch_shared(
                            instance, context, method, args).await.unwrap_or_else(|error|
                            ::composition_compat::portable::CallEffect {
                                value: Err(error), undo: None,
                            });
                        Ok(effect.into_local(owner, executor))
                    })
                })
        }
    }
}
pub(super) fn client(client: &Ident, ty: &Type, methods: &[TokenStream]) -> TokenStream {
    quote! {
        /// 两种部署共享的受检客户端；不重新发现服务或复制业务状态
        #[derive(Clone)]
        pub struct #client {
            object: ::composition_compat::portable::ServiceObject,
            context: ::composition_compat::portable::CallContext,
        }
        impl #client {
            /// 仅替换实际调用者，不更换能力或提供者
            pub fn in_context(&self, context: impl Into<
                ::composition_compat::portable::CallContext>) -> Self {
                Self { object: self.object.clone(), context: context.into() }
            }
            /// 完整指纹检查；同一API接受本地或传输中立能力
            pub fn new(object: impl Into<::composition_compat::portable::ServiceObject>,
                context: impl Into<::composition_compat::portable::CallContext>)
                -> ::composition_compat::Result<Self> {
                Self::new_at(object, context,
                    <#ty as ::composition_compat::ExportObject>::interface_id())
            }
            /// 动态根身份仍核对完整Contract
            pub fn new_at(object: impl Into<::composition_compat::portable::ServiceObject>,
                context: impl Into<::composition_compat::portable::CallContext>,
                interface: ::composition_compat::InterfaceId)
                -> ::composition_compat::Result<Self> {
                let object = object.into();
                let expected = <#ty as ::composition_compat::ExportObject>::contract_at(interface);
                if object.contract().fingerprint()? != expected.fingerprint()? {
                    return Err(::composition_compat::Error::ContractMismatch(
                        "portable client".into()));
                }
                Ok(Self { object, context: context.into() })
            }
            #(#methods)*
        }
        impl ::composition_compat::ClientBinding for #client {
            fn interface_id() -> ::composition_compat::InterfaceId {
                <#ty as ::composition_compat::ExportObject>::interface_id()
            }
            fn contract_at(interface: ::composition_compat::InterfaceId)
                -> ::composition_compat::Contract {
                <#ty as ::composition_compat::ExportObject>::contract_at(interface)
            }
            fn bind(object: ::composition_compat::Object,
                context: ::composition_compat::GuestContext,
                interface: ::composition_compat::InterfaceId)
                -> ::composition_compat::Result<Self> {
                Self::new_at(object, context, interface)
            }
        }
        impl ::composition_compat::portable::PortableBinding for #client {
            fn interface_id() -> ::composition_compat::InterfaceId {
                <#ty as ::composition_compat::ExportObject>::interface_id()
            }
            fn contract_at(interface: ::composition_compat::InterfaceId)
                -> ::composition_compat::Contract {
                <#ty as ::composition_compat::ExportObject>::contract_at(interface)
            }
            fn bind_shared(object: ::composition_compat::portable::ServiceObject,
                context: ::composition_compat::portable::CallContext,
                interface: ::composition_compat::InterfaceId)
                -> ::composition_compat::Result<Self> {
                Self::new_at(object, context, interface)
            }
        }
    }
}
