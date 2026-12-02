//! 结构体的名义记录编码；严格核对身份和字段数量后逐字段解码
use proc_macro2::TokenStream;
use quote::quote;
use syn::{DataStruct, Ident};

use super::{ValueFragments, fields::FieldSet};

pub(super) fn generate(
    name: &Ident,
    type_name: &TokenStream,
    data: &DataStruct,
) -> ValueFragments {
    let fields = FieldSet::new(&data.fields);
    ValueFragments {
        shape: fields.shape(),
        encode: encode(type_name, &fields),
        decode: decode(name, type_name, &fields),
    }
}

fn encode(type_name: &TokenStream, fields: &FieldSet<'_>) -> TokenStream {
    let keys = &fields.keys;
    let accesses = fields.accesses();
    quote! {
        Ok(::composition_compat::Value::Record {
            type_name: (#type_name).to_owned(),
            fields: ::composition_compat::ValueMap::from([
                #(
                    (
                        #keys.into(),
                        ::composition_compat::ComponentValue::into_value(#accesses)?
                    )
                ),*
            ])
        })
    }
}

fn decode(
    name: &Ident,
    type_name: &TokenStream,
    fields: &FieldSet<'_>,
) -> TokenStream {
    let len = fields.keys.len();
    let decode_fields = fields.decode();
    let construct = fields.construct(quote!(Self));
    quote! {
        let ::composition_compat::Value::Record {
            type_name,
            mut fields,
        } = value else {
            return Err(::composition_compat::Error::ValueType(stringify!(#name)));
        };
        if type_name.as_str() != #type_name || fields.len() != #len {
            return Err(::composition_compat::Error::ValueType(stringify!(#name)));
        }
        #decode_fields
        Ok(#construct)
    }
}
