//! 接口声明与公开方法校验；诊断文本和检查顺序属于宏的用户边界
use std::collections::BTreeSet;

use proc_macro2::TokenStream;
use quote::format_ident;
use syn::{FnArg, Ident, ImplItemFn, ItemImpl, LitInt, LitStr, Type};

pub(super) struct Identity {
    pub namespace: LitStr,
    pub name: LitStr,
    pub version: LitInt,
    pub portable: bool,
}

pub(super) fn identity(
    args: TokenStream,
    item: &ItemImpl,
) -> syn::Result<Identity> {
    let mut namespace = None;
    let mut name = None;
    let mut version = None;
    let mut portable = false;
    let parser = syn::meta::parser(|meta| {
        if meta.path.is_ident("portable") {
            if portable {
                return Err(meta.error("重复portable选项"));
            }
            portable = true;
        } else if meta.path.is_ident("namespace") {
            namespace = Some(meta.value()?.parse::<LitStr>()?);
        } else if meta.path.is_ident("name") {
            name = Some(meta.value()?.parse::<LitStr>()?);
        } else if meta.path.is_ident("version") {
            version = Some(meta.value()?.parse::<LitInt>()?);
        } else {
            return Err(meta.error("未知接口选项"));
        }
        Ok(())
    });
    syn::parse::Parser::parse2(parser, args)?;
    let error = || {
        syn::Error::new_spanned(&item.self_ty, "需要 namespace、name、version")
    };
    let identity = Identity {
        namespace: namespace.ok_or_else(error)?,
        name: name.ok_or_else(error)?,
        version: version.ok_or_else(error)?,
        portable,
    };
    if identity.version.base10_parse::<u32>()? == 0 {
        return Err(syn::Error::new_spanned(
            &identity.version,
            "接口版本必须大于0",
        ));
    }
    Ok(identity)
}

pub(super) fn client_name(item: &ItemImpl) -> syn::Result<Ident> {
    if item.trait_.is_some() || !item.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(item, "请导出具体类型的固有 impl"));
    }
    let Type::Path(path) = item.self_ty.as_ref() else {
        return Err(syn::Error::new_spanned(&item.self_ty, "需要命名对象类型"));
    };
    Ok(format_ident!(
        "{}Client",
        path.path.segments.last().unwrap().ident
    ))
}

pub(super) fn method_label(
    method: &mut ImplItemFn,
    labels: &mut BTreeSet<String>,
) -> syn::Result<String> {
    let wire_name = take_wire_name(method)?;
    let signature = &method.sig;
    let name = &signature.ident;
    if matches!(name.to_string().as_str(), "new" | "new_at" | "in_context") {
        return Err(syn::Error::new_spanned(
            signature,
            "方法名与生成客户端保留方法冲突",
        ));
    }
    let label = wire_name
        .map(|name| name.value())
        .unwrap_or_else(|| name.to_string());
    if label.is_empty()
        || label.len() > 128
        || !label.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
        })
    {
        return Err(syn::Error::new_spanned(signature, "wire方法名无效"));
    }
    if !labels.insert(label.clone()) {
        return Err(syn::Error::new_spanned(signature, "wire方法名重复"));
    }
    validate_receiver(method)?;
    Ok(label)
}

fn take_wire_name(method: &mut ImplItemFn) -> syn::Result<Option<LitStr>> {
    let mut wire_name = None;
    let mut attributes = Vec::new();
    for attribute in std::mem::take(&mut method.attrs) {
        if attribute.path().is_ident("component_method") {
            attribute.parse_nested_meta(|meta| {
                if !meta.path.is_ident("name") || wire_name.is_some() {
                    return Err(meta.error("仅允许一个wire方法name"));
                }
                wire_name = Some(meta.value()?.parse::<LitStr>()?);
                Ok(())
            })?;
        } else {
            attributes.push(attribute);
        }
    }
    method.attrs = attributes;
    Ok(wire_name)
}

fn validate_receiver(method: &ImplItemFn) -> syn::Result<()> {
    let signature = &method.sig;
    if !signature.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(
            signature,
            "导出方法不能带未实例化泛型",
        ));
    }
    let Some(FnArg::Receiver(receiver)) = signature.inputs.first() else {
        return Err(syn::Error::new_spanned(signature, "导出方法需要 &self"));
    };
    if receiver.reference.is_none() || receiver.mutability.is_some() {
        return Err(syn::Error::new_spanned(
            receiver,
            "异步对象请使用 &self 和内部可变性",
        ));
    }
    Ok(())
}
