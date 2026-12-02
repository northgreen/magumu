//! 枚举共用字段模型，但保持 Variant + Map 的既有 wire 外壳
use proc_macro2::TokenStream;
use quote::quote;
use syn::{DataEnum, Ident, Variant};

use super::{ValueFragments, fields::FieldSet};

pub(super) fn generate(
    name: &Ident,
    type_name: &TokenStream,
    data: &DataEnum,
) -> ValueFragments {
    let variants = data
        .variants
        .iter()
        .map(|variant| variant_fragments(type_name, variant));
    let mut shapes = Vec::new();
    let mut encodes = Vec::new();
    let mut decodes = Vec::new();
    for (shape, encode, decode) in variants {
        shapes.push(shape);
        encodes.push(encode);
        decodes.push(decode);
    }
    ValueFragments {
        shape: quote! {
            ::composition_compat::Shape::Variant(
                ::std::collections::BTreeMap::from([#(#shapes),*])
            )
        },
        encode: quote!(match self { #(#encodes),* }),
        decode: decode_variant(name, type_name, &decodes),
    }
}

fn variant_fragments(
    type_name: &TokenStream,
    variant: &Variant,
) -> (TokenStream, TokenStream, TokenStream) {
    let case = variant.ident.to_string();
    let fields = FieldSet::new(&variant.fields);
    let shape = fields.shape();
    let name = &variant.ident;
    let pattern = fields.construct(quote!(Self::#name));
    (
        quote!((#case.into(), #shape)),
        encode_case(type_name, &case, &pattern, &fields),
        decode_case(&case, &pattern, &fields),
    )
}

fn encode_case(
    type_name: &TokenStream,
    case: &str,
    pattern: &TokenStream,
    fields: &FieldSet<'_>,
) -> TokenStream {
    let keys = &fields.keys;
    let bindings = &fields.bindings;
    quote! {
        #pattern => Ok(::composition_compat::Value::Variant {
            type_name: (#type_name).to_owned(),
            case: #case.into(),
            value: Box::new(::composition_compat::Value::Map(
                ::composition_compat::ValueMap::from([
                    #(
                        (
                            #keys.into(),
                            ::composition_compat::ComponentValue::into_value(#bindings)?
                        )
                    ),*
                ])
            ))
        })
    }
}

fn decode_case(
    case: &str,
    pattern: &TokenStream,
    fields: &FieldSet<'_>,
) -> TokenStream {
    let len = fields.keys.len();
    let decode_fields = fields.decode();
    quote! {
        #case => {
            let ::composition_compat::Value::Map(mut fields) = *payload else {
                return Err(::composition_compat::Error::ValueType(#case));
            };
            if fields.len() != #len {
                return Err(::composition_compat::Error::ValueType(#case));
            }
            #decode_fields
            Ok(#pattern)
        }
    }
}

fn decode_variant(
    name: &Ident,
    type_name: &TokenStream,
    decodes: &[TokenStream],
) -> TokenStream {
    quote! {
        let ::composition_compat::Value::Variant {
            type_name,
            case,
            value: payload,
        } = value else {
            return Err(::composition_compat::Error::ValueType(stringify!(#name)));
        };
        if type_name.as_str() != #type_name {
            return Err(::composition_compat::Error::ValueType(stringify!(#name)));
        }
        match case.as_str() {
            #(#decodes),*,
            _ => Err(::composition_compat::Error::ValueType(stringify!(#name)))
        }
    }
}
