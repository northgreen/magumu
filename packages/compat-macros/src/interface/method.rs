//! 单方法模型：wire 参数与注入上下文分开，描述/分派/客户端共享签名
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{
    FnArg, GenericArgument, Ident, PathArguments, ReturnType, Signature, Type,
};

pub(super) struct Method<'a> {
    pub name: &'a Ident,
    pub label: String,
    pub types: Vec<&'a Type>,
    pub bindings: Vec<Ident>,
    pub call_args: Vec<TokenStream>,
    pub output: &'a Type,
    pub effect: bool,
    pub contextual: bool,
    pub neutral: bool,
    pub await_call: Option<TokenStream>,
}

impl<'a> Method<'a> {
    pub fn parse(signature: &'a Signature, label: String) -> syn::Result<Self> {
        let (output, effect) = result_output(signature)?;
        let mut method = Self {
            name: &signature.ident,
            label,
            types: Vec::new(),
            bindings: Vec::new(),
            call_args: Vec::new(),
            output,
            effect,
            contextual: false,
            neutral: false,
            await_call: signature.asyncness.map(|_| quote!(.await)),
        };
        method.arguments(signature);
        Ok(method)
    }

    fn arguments(&mut self, signature: &'a Signature) {
        for (index, argument) in signature.inputs.iter().skip(1).enumerate() {
            let FnArg::Typed(argument) = argument else {
                unreachable!()
            };
            if is_context(&argument.ty) || is_neutral(&argument.ty) {
                // _context 是调用器传入的实际 caller，不是对象代码 owner
                self.call_args.push(quote!(_context.clone()));
                self.contextual = true;
                self.neutral = is_neutral(&argument.ty);
                continue;
            }
            let binding = format_ident!("argument_{index}");
            self.call_args.push(quote!(#binding));
            self.bindings.push(binding);
            self.types.push(argument.ty.as_ref());
        }
    }

    pub fn portable(&self) -> bool {
        !self.contextual && !self.effect
    }

    pub fn description(&self) -> TokenStream {
        let Self {
            label,
            types,
            output,
            ..
        } = self;
        quote! {
            (#label.into(), ::composition_compat::Method {
                arguments: vec![
                    #(<#types as ::composition_compat::ComponentValue>::shape(&mut types)),*
                ],
                output: <#output as ::composition_compat::ComponentValue>::shape(&mut types)
            })
        }
    }

    pub fn decode_arguments(&self) -> TokenStream {
        let Self {
            bindings, types, ..
        } = self;
        quote! {
            let mut arguments = arguments.into_iter();
            #(
                let #bindings = <#types as ::composition_compat::ComponentValue>::from_value(
                    arguments.next()
                        .ok_or(::composition_compat::Error::ValueType("argument"))?
                )?;
            )*
        }
    }
}

fn is_neutral(ty: &Type) -> bool {
    matches!(ty, Type::Path(path) if path.path.segments.last()
        .is_some_and(|segment| segment.ident == "CallContext"))
}

fn is_context(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Path(path)
            if path.path.segments.last()
                .is_some_and(|segment| segment.ident == "GuestContext")
    )
}

fn result_output(signature: &Signature) -> syn::Result<(&Type, bool)> {
    let ReturnType::Type(_, ty) = &signature.output else {
        return Err(syn::Error::new_spanned(signature, "需要显式 Result<T>"));
    };
    result_type(ty)
}

/// Result 的错误仍原样通过 ? 传播；TypedEffect 只剥开输出形状，不丢回执
fn result_type(ty: &Type) -> syn::Result<(&Type, bool)> {
    let Type::Path(path) = ty else {
        return Err(syn::Error::new_spanned(ty, "方法必须返回 Result<T>"));
    };
    let segment = path.path.segments.last().unwrap();
    if segment.ident != "Result" {
        return Err(syn::Error::new_spanned(ty, "方法必须返回 Result<T>"));
    }
    let PathArguments::AngleBracketed(args) = &segment.arguments else {
        return Err(syn::Error::new_spanned(ty, "缺少结果类型"));
    };
    let Some(GenericArgument::Type(inner)) = args.args.first() else {
        return Err(syn::Error::new_spanned(ty, "缺少结果类型"));
    };
    if let Type::Path(path) = inner {
        let last = path.path.segments.last().unwrap();
        if (last.ident == "TypedEffect" || last.ident == "CallEffect")
            && let PathArguments::AngleBracketed(args) = &last.arguments
            && let Some(GenericArgument::Type(output)) = args.args.first()
        {
            return Ok((output, true));
        }
    }
    Ok((inner, false))
}
