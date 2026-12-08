//! 命名/位置字段共用 wire 键、局部绑定和构造表达式
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Fields, Ident, Type};

pub(super) struct FieldSet<'a> {
    pub names: Vec<Ident>,
    pub types: Vec<&'a Type>,
    pub bindings: Vec<Ident>,
    pub keys: Vec<String>,
    fields: &'a Fields,
}

impl<'a> FieldSet<'a> {
    pub fn new(fields: &'a Fields) -> Self {
        let (names, types): (Vec<_>, Vec<_>) = fields
            .iter()
            .enumerate()
            .map(|(index, field)| {
                (
                    field
                        .ident
                        .clone()
                        .unwrap_or_else(|| format_ident!("_{index}")),
                    &field.ty,
                )
            })
            .unzip();
        let bindings = names
            .iter()
            .map(|name| format_ident!("field_{name}"))
            .collect();
        let keys = names.iter().map(ToString::to_string).collect();
        Self {
            names,
            types,
            bindings,
            keys,
            fields,
        }
    }

    pub fn construct(&self, prefix: TokenStream) -> TokenStream {
        let Self {
            names, bindings, ..
        } = self;
        match self.fields {
            Fields::Named(_) => quote!(#prefix { #(#names: #bindings),* }),
            Fields::Unnamed(_) => quote!(#prefix(#(#bindings),*)),
            Fields::Unit => prefix,
        }
    }

    pub fn accesses(&self) -> Vec<TokenStream> {
        if matches!(self.fields, Fields::Named(_)) {
            return self.names.iter().map(|name| quote!(self.#name)).collect();
        }
        (0..self.names.len())
            .map(syn::Index::from)
            .map(|index| quote!(self.#index))
            .collect()
    }

    /// 描述遍历和转换均使用声明顺序；Map 的排序策略仍由 BTreeMap 决定
    pub fn shape(&self) -> TokenStream {
        let Self { keys, types, .. } = self;
        quote! {
            ::composition_compat::Shape::Record(::std::collections::BTreeMap::from([
                #(
                    (
                        #keys.into(),
                        <#types as ::composition_compat::ComponentValue>::shape(types)
                    )
                ),*
            ]))
        }
    }

    pub fn decode(&self) -> TokenStream {
        let Self {
            keys,
            types,
            bindings,
            ..
        } = self;
        quote! {
            #(
                let #bindings = <#types as ::composition_compat::ComponentValue>::from_value(
                    fields.remove(#keys)
                        .ok_or(::composition_compat::Error::ValueType(#keys))?
                )?;
            )*
        }
    }
}
