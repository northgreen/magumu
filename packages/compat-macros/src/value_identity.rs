//! 稳定 wire 身份仅适用于具体 DTO，不从 Rust 模块路径推导协议名称
use quote::quote;
use syn::{Attribute, Data, DeriveInput, LitInt, LitStr};

pub fn type_name(input: &DeriveInput) -> syn::Result<proc_macro2::TokenStream> {
    reject_nested_attributes(input)?;
    let attributes = input
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("component_value"))
        .collect::<Vec<_>>();
    if attributes.is_empty() {
        return Ok(quote!(::std::any::type_name::<Self>()));
    }
    if attributes.len() != 1 {
        return Err(syn::Error::new_spanned(
            attributes[1],
            "重复 component_value 属性",
        ));
    }
    if !input.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(
            &input.generics,
            "稳定 component_value 身份需要具体 DTO，不能用于泛型声明",
        ));
    }
    parse_identity(attributes[0])
}

fn parse_identity(
    attribute: &Attribute,
) -> syn::Result<proc_macro2::TokenStream> {
    let mut name = None;
    let mut version = None;
    attribute.parse_nested_meta(|meta| {
        if meta.path.is_ident("name") {
            if name.is_some() {
                return Err(meta.error("重复 name"));
            }
            name = Some(meta.value()?.parse::<LitStr>()?);
        } else if meta.path.is_ident("version") {
            if version.is_some() {
                return Err(meta.error("重复 version"));
            }
            version = Some(meta.value()?.parse::<LitInt>()?);
        } else {
            return Err(meta.error("未知 component_value 选项"));
        }
        Ok(())
    })?;
    let name =
        name.ok_or_else(|| syn::Error::new_spanned(attribute, "缺少 name"))?;
    let version = version
        .ok_or_else(|| syn::Error::new_spanned(attribute, "缺少 version"))?;
    let text = name.value();
    if text.is_empty()
        || !text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(syn::Error::new_spanned(
            name,
            "name 需要非空 ASCII 字母、数字或 ._-",
        ));
    }
    let number = version.base10_parse::<u32>()?;
    if number == 0 || !version.suffix().is_empty() {
        return Err(syn::Error::new_spanned(
            version,
            "version 需要无后缀非零 u32",
        ));
    }
    let identity = format!("{text}/v{number}");
    Ok(quote!(#identity))
}

fn reject_nested_attributes(input: &DeriveInput) -> syn::Result<()> {
    match &input.data {
        Data::Struct(data) => reject_fields(&data.fields),
        Data::Enum(data) => {
            for variant in &data.variants {
                reject_attributes(&variant.attrs)?;
                reject_fields(&variant.fields)?;
            }
            Ok(())
        }
        Data::Union(data) => {
            reject_fields(&syn::Fields::Named(data.fields.clone()))
        }
    }
}

fn reject_fields(fields: &syn::Fields) -> syn::Result<()> {
    for field in fields {
        reject_attributes(&field.attrs)?;
    }
    Ok(())
}

fn reject_attributes(attributes: &[Attribute]) -> syn::Result<()> {
    for attribute in attributes {
        if attribute.path().is_ident("component_value") {
            return Err(syn::Error::new_spanned(
                attribute,
                "component_value 只能标记 DTO 类型",
            ));
        }
    }
    Ok(())
}
