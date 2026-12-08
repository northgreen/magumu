//! 原生SDK分派生成：外部数据走NativeValue，Host注入与EffectValue回执分开处理
//!
//! 不生成裸指针操作或语言绑定，ABI内存与代码租约由compat-native负责
use quote::{format_ident, quote};
use syn::{FnArg, GenericArgument, ItemImpl, PathArguments, ReturnType, Type};
pub(crate) fn expand(
    args: proc_macro2::TokenStream,
    item: ItemImpl,
) -> syn::Result<proc_macro2::TokenStream> {
    let mut namespace = None;
    let mut name = None;
    let mut version = None;
    let parser = syn::meta::parser(|meta| {
        if meta.path.is_ident("namespace") {
            namespace = Some(meta.value()?.parse::<syn::LitStr>()?);
        } else if meta.path.is_ident("name") {
            name = Some(meta.value()?.parse::<syn::LitStr>()?);
        } else if meta.path.is_ident("version") {
            version = Some(meta.value()?.parse::<syn::LitInt>()?);
        } else {
            return Err(meta.error("未知接口选项"));
        }
        Ok(())
    });
    syn::parse::Parser::parse2(parser, args)?;
    let missing =
        || syn::Error::new_spanned(&item.self_ty, "需要namespace/name/version");
    let namespace = namespace.ok_or_else(missing)?;
    let name = name.ok_or_else(missing)?;
    let version = version.ok_or_else(missing)?;
    if item.trait_.is_some() || !item.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(&item, "需要具体固有impl"));
    }
    let ty = &item.self_ty;
    let mut descriptions = vec![];
    let mut arms = vec![];
    for member in &item.items {
        let syn::ImplItem::Fn(method) = member else {
            continue;
        };
        if !matches!(method.vis, syn::Visibility::Public(_)) {
            continue;
        }
        let sig = &method.sig;
        let method_name = &sig.ident;
        let label = method_name.to_string();
        let Some(FnArg::Receiver(receiver)) = sig.inputs.first() else {
            return Err(syn::Error::new_spanned(sig, "需要&self"));
        };
        if receiver.reference.is_none()
            || receiver.mutability.is_some()
            || !sig.generics.params.is_empty()
        {
            return Err(syn::Error::new_spanned(sig, "只支持&self和具体参数"));
        }
        let mut types = vec![];
        let mut variables = vec![];
        let mut call_args = vec![];
        for (index, arg) in sig.inputs.iter().skip(1).enumerate() {
            let FnArg::Typed(arg) = arg else {
                unreachable!()
            };
            if matches!(
                arg.ty.as_ref(),
                Type::Path(p)
                    if p.path.segments.last().is_some_and(|s| s.ident == "Host")
            ) {
                call_args.push(quote!(host.clone()));
                continue;
            }
            let variable = format_ident!("argument_{index}");
            call_args.push(quote!(#variable));
            variables.push(variable);
            types.push(&arg.ty);
        }
        let ReturnType::Type(_, ret) = &sig.output else {
            return Err(syn::Error::new_spanned(sig, "需要NativeResult<T>"));
        };
        let mut output = first_type(ret)?;
        let effect = matches!(
            output,
            Type::Path(p)
                if p.path.segments.last().is_some_and(|s| s.ident == "EffectValue")
        );
        if effect {
            output = first_type(output)?;
        }
        // Host 由调用上下文注入；这里只为线上参数生成 Shape，避免把宿主能力
        // 当作可由模块外部构造的数据。返回类型与分派中的转换使用同一 output。
        descriptions.push(quote! {
            (
                #label.into(),
                ::composition_compat::Method {
                    arguments: vec![#(
                        <#types as ::composition_native::typed::NativeValue>::shape(&mut types)
                    ),*],
                    output:
                        <#output as ::composition_native::typed::NativeValue>::shape(
                            &mut types,
                        ),
                },
            )
        });
        let await_call = sig.asyncness.map(|_| quote!(.await));
        let convert = if effect {
            quote!(Ok(result.erase()))
        } else {
            quote!(Ok(::composition_native::sdk::NativeEffect::read(
                ::composition_native::typed::NativeValue::into_wire(result)?
            )))
        };
        let len = variables.len();
        // 先校验数量再逐个解码；不能在调用业务方法后才发现无效参数。
        // EffectValue 保留其 undo，普通返回值才包装成只读 NativeEffect。
        arms.push(quote! {
            #label => {
                if args.len() != #len {
                    return Err("参数个数不符".into());
                }
                let mut args = args.into_iter();
                #(
                    let #variables =
                        <#types as ::composition_native::typed::NativeValue>::from_wire(
                            args.next().ok_or("缺少参数")?
                        )?;
                )*
                let result = self.#method_name(#(#call_args),*)#await_call?;
                #convert
            }
        });
    }
    Ok(quote! {
        #item

        impl ::composition_native::typed::NativeExport for #ty {
            fn native_contract() -> ::composition_compat::Contract {
                let mut types = ::std::collections::BTreeMap::new();
                let methods = ::std::collections::BTreeMap::from([#(#descriptions),*]);
                ::composition_compat::Contract {
                    interface: ::composition_compat::InterfaceId {
                        namespace: #namespace.into(),
                        name: #name.into(),
                        major: #version,
                    },
                    types,
                    methods,
                }
            }

            fn native_dispatch(
                self: ::std::rc::Rc<Self>,
                host: ::composition_native::sdk::Host,
                method: String,
                args: Vec<::composition_native::Wire>,
            ) -> ::composition_native::sdk::NativeFuture<
                ::composition_native::sdk::NativeEffect
            > {
                Box::pin(async move {
                    let _ = &host;
                    match method.as_str() {
                        #(#arms,)*
                        _ => Err("未知方法".into()),
                    }
                })
            }
        }
    })
}
fn first_type(ty: &Type) -> syn::Result<&Type> {
    let Type::Path(path) = ty else {
        return Err(syn::Error::new_spanned(ty, "需要Result类型"));
    };
    let PathArguments::AngleBracketed(args) =
        &path.path.segments.last().unwrap().arguments
    else {
        return Err(syn::Error::new_spanned(ty, "缺少结果类型"));
    };
    let Some(GenericArgument::Type(inner)) = args.args.first() else {
        return Err(syn::Error::new_spanned(ty, "缺少结果类型"));
    };
    Ok(inner)
}
