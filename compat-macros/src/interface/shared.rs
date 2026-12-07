//! 显式portable接口：同一签名生成本地桥、完整中立分派与同语义客户端
use super::method::Method;
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Ident, Type};

pub(super) fn validate(
    method: &Method<'_>,
    signature: &syn::Signature,
) -> syn::Result<()> {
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
    let types = &method.types;
    let output = method.output;
    let result = if *effect {
        quote! { Ok(result.erase()) }
    } else {
        quote! {
            Ok(::composition_compat::portable::CallEffect::read(
                ::composition_compat::ComponentValue::into_value(result)?,
            ))
        }
    };
    quote! {
        #label => {
            // 类型系统证明参数及输出；别名、DTO和容器不能绕过此边界。
            fn __portable_value<T: ::composition_compat::PortableValue>() {}
            #(__portable_value::<#types>();)*
            __portable_value::<#output>();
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
            ) -> ::composition_compat::LocalFuture<
                ::composition_compat::Result<
                    ::composition_compat::portable::CallEffect<
                        ::composition_compat::Value
                    >
                >
            > {
                Box::pin(async move {
                    match method.as_str() {
                        #(#arms,)*
                        _ => Err(
                            ::composition_compat::Error::UnknownMethod(method)
                        ),
                    }
                })
            }
        }
    }
}

pub(super) fn local(arms: &[TokenStream]) -> TokenStream {
    let dispatch = local_dispatch(arms);
    let export = local_export();
    quote! { #dispatch #export }
}

/// 本地直接分派缺少执行器，沿用caller包装undo；导出桥另保留代码owner。
fn local_dispatch(arms: &[TokenStream]) -> TokenStream {
    quote! {
        fn dispatch(
            &self,
            context: ::composition_compat::GuestContext,
            method: String,
            arguments: Vec<::composition_compat::Value>,
        ) -> ::std::pin::Pin<Box<dyn ::std::future::Future<
            Output = ::composition_compat::Result<::composition_compat::Effect>
        > + '_>> {
            use ::composition_compat::portable::{CallContext, CallEffect};
            let _context = CallContext::caller(context);
            Box::pin(async move {
                let result = match method.as_str() {
                    #(#arms,)*
                    _ => Err(
                        ::composition_compat::Error::UnknownMethod(method)
                    ),
                }.unwrap_or_else(|error| CallEffect {
                    value: Err(error),
                    undo: None,
                });
                let value = result.value;
                let undo = result.undo.map(|undo| Box::new(move |context| {
                    undo(CallContext::caller(context))
                }) as ::composition_compat::LocalUndo);
                Ok(::composition_compat::Effect { value, undo })
            })
        }
    }
}

/// 具名桥负责上下文和回执转换；对象工厂闭包只克隆并转交调用。
fn local_export() -> TokenStream {
    quote! {
        fn export(
            self: ::std::rc::Rc<Self>,
            executor: &::composition_compat::LocalExecutor,
            owner: ::composition_compat::GuestContext,
        ) -> ::composition_compat::Result<::composition_compat::Object> {
            use ::composition_compat::portable::CallContext;
            let context = CallContext::local(
                owner.clone(), owner, executor.clone(),
            );
            let value = context.publish(self)?.into_value();
            let ::composition_compat::Value::Object(object) = value else {
                unreachable!("local backend");
            };
            Ok(object)
        }
        fn export_owned(
            self: ::std::rc::Rc<Self>,
            executor: &::composition_compat::LocalExecutor,
            owner: ::composition_compat::portable::CodeOwner,
            interface: ::composition_compat::InterfaceId,
        ) -> ::composition_compat::Result<::composition_compat::Object> {
            async fn dispatch_owned<T>(
                instance: ::std::rc::Rc<T>,
                caller: ::composition_compat::GuestContext,
                owner: ::composition_compat::portable::CodeOwner,
                executor: ::composition_compat::LocalExecutor,
                method: String,
                args: Vec<::composition_compat::Value>,
            ) -> ::composition_compat::Result<::composition_compat::Effect>
            where
                T: ::composition_compat::portable::PortableExport,
            {
                use ::composition_compat::portable::{CallContext, CallEffect};
                let context = CallContext::local_owned(
                    caller, owner.clone(), executor.clone(),
                );
                let effect = instance.dispatch_shared(context, method, args)
                    .await
                    .unwrap_or_else(|error| CallEffect {
                        value: Err(error),
                        undo: None,
                    });
                Ok(effect.into_local(owner, executor))
            }
            let local = executor.clone();
            ::composition_compat::Object::export_owner(
                executor,
                owner.clone(),
                Self::contract_at(interface),
                move |caller, method, args| Box::pin(dispatch_owned(
                    self.clone(), caller, owner.clone(), local.clone(),
                    method, args,
                )),
            )
        }
    }
}

pub(super) fn client(
    client: &Ident,
    ty: &Type,
    methods: &[TokenStream],
) -> TokenStream {
    quote! {
        /// 两种部署共享的受检客户端；不重新发现服务或复制业务状态
        #[derive(Clone)]
        pub struct #client {
            object: ::composition_compat::portable::ServiceObject,
            context: ::composition_compat::portable::CallContext,
        }
        impl #client {
            /// 仅替换实际调用者，不更换能力或提供者
            pub fn in_context(
                &self,
                context: impl Into<::composition_compat::portable::CallContext>,
            ) -> Self {
                Self {
                    object: self.object.clone(),
                    context: context.into(),
                }
            }
            /// 完整指纹检查；同一API接受本地或传输中立能力
            pub fn new(
                object: impl Into<
                    ::composition_compat::portable::ServiceObject
                >,
                context: impl Into<::composition_compat::portable::CallContext>,
            ) -> ::composition_compat::Result<Self> {
                Self::new_at(
                    object, context,
                    <#ty as ::composition_compat::ExportObject>::interface_id(),
                )
            }
            /// 动态根身份仍核对完整Contract
            pub fn new_at(
                object: impl Into<
                    ::composition_compat::portable::ServiceObject
                >,
                context: impl Into<::composition_compat::portable::CallContext>,
                interface: ::composition_compat::InterfaceId,
            ) -> ::composition_compat::Result<Self> {
                use ::composition_compat::ExportObject;
                let object = object.into();
                let expected = <#ty as ExportObject>::contract_descriptor_at(interface)?;
                if object.fingerprint() != expected.fingerprint() {
                    return Err(::composition_compat::Error::ContractMismatch(
                        "portable client".into(),
                    ));
                }
                Ok(Self { object, context: context.into() })
            }
            #(#methods)*
        }
        impl ::composition_compat::ClientBinding for #client {
            fn interface_id() -> ::composition_compat::InterfaceId {
                <#ty as ::composition_compat::ExportObject>::interface_id()
            }
            fn contract_at(
                interface: ::composition_compat::InterfaceId,
            ) -> ::composition_compat::Contract {
                use ::composition_compat::ExportObject;
                <#ty as ExportObject>::contract_at(interface)
            }
            fn bind(
                object: ::composition_compat::Object,
                context: ::composition_compat::GuestContext,
                interface: ::composition_compat::InterfaceId,
            ) -> ::composition_compat::Result<Self> {
                Self::new_at(object, context, interface)
            }
        }
        impl ::composition_compat::portable::PortableBinding for #client {
            fn interface_id() -> ::composition_compat::InterfaceId {
                <#ty as ::composition_compat::ExportObject>::interface_id()
            }
            fn contract_at(
                interface: ::composition_compat::InterfaceId,
            ) -> ::composition_compat::Contract {
                use ::composition_compat::ExportObject;
                <#ty as ExportObject>::contract_at(interface)
            }
            fn bind_shared(
                object: ::composition_compat::portable::ServiceObject,
                context: ::composition_compat::portable::CallContext,
                interface: ::composition_compat::InterfaceId,
            ) -> ::composition_compat::Result<Self> {
                Self::new_at(object, context, interface)
            }
        }
    }
}
