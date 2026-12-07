//! 本地 Effect 分派与只含数据的 portable 分派，不跨 ABI 搬运本地 undo
use proc_macro2::TokenStream;
use quote::quote;

use super::method::Method;

pub(super) fn local_arm(method: &Method<'_>) -> TokenStream {
    let Method {
        label,
        name,
        call_args,
        await_call,
        effect,
        ..
    } = method;
    let decode = method.decode_arguments();
    // erase 内部保留 undo，即使输出 into_value 失败也不能先用 ? 丢弃回执
    let convert = if *effect {
        quote!(Ok(result.erase()))
    } else {
        quote! {
            Ok(::composition_compat::Effect::read(
                ::composition_compat::ComponentValue::into_value(result)?
            ))
        }
    };
    quote! {
        #label => {
            #decode
            let result = instance.#name(#(#call_args),*)#await_call?;
            #convert
        }
    }
}

pub(super) fn portable_arm(method: &Method<'_>) -> TokenStream {
    let Method {
        label,
        name,
        call_args,
        await_call,
        ..
    } = method;
    let decode = method.decode_arguments();
    quote! {
        #label => {
            #decode
            let result = instance.#name(#(#call_args),*)#await_call?;
            ::composition_compat::ComponentValue::into_value(result)
        }
    }
}

pub(super) fn local(arms: &[TokenStream]) -> TokenStream {
    quote! {
        fn dispatch(
            &self,
            _context: ::composition_compat::GuestContext,
            method: String,
            arguments: Vec<::composition_compat::Value>
        ) -> ::std::pin::Pin<Box<dyn ::std::future::Future<
            Output = ::composition_compat::Result<::composition_compat::Effect>
        > + '_>> {
            let instance = self;
            Box::pin(async move {
                match method.as_str() {
                    #(#arms),*,
                    _ => Err(::composition_compat::Error::UnknownMethod(method))
                }
            })
        }
    }
}

pub(super) fn portable(arms: &[TokenStream]) -> TokenStream {
    quote! {
        fn dispatch_portable(
            &self, method: String, arguments: Vec<::composition_compat::Value>
        ) -> ::std::pin::Pin<Box<dyn ::std::future::Future<
            Output = ::composition_compat::Result<::composition_compat::Value>
        > + '_>> {
            let _instance = self;
            let _arguments = &arguments;
            Box::pin(async move {
                let instance = _instance;
                let _ = &instance;
                match method.as_str() {
                    #(#arms,)*
                    _ => Err(::composition_compat::Error::UnknownMethod(method))
                }
            })
        }
    }
}

pub(super) fn export() -> TokenStream {
    // export 绑定原始代码 owner；每次调用的 context 单独转发给 dispatch
    // export_owned 的额外 owner 保护由 ExportObject 公开 API 提供，不在宏内重新实现
    quote! {
        fn export(
            self: ::std::rc::Rc<Self>,
            executor: &::composition_compat::LocalExecutor,
            owner: ::composition_compat::GuestContext
        ) -> ::composition_compat::Result<::composition_compat::Object> {
            ::composition_compat::Object::export_descriptor(
                executor,
                owner.core_owner(),
                Self::contract_descriptor()?,
                move |context, method, arguments| {
                    let instance = self.clone();
                    Box::pin(async move {
                        ::composition_compat::ExportObject::dispatch(
                            instance.as_ref(),
                            context,
                            method,
                            arguments,
                        ).await
                    })
                }
            )
        }
    }
}
