//! 独立手写签名基线：不通过生成契约对比自身掩盖公开 API 漂移
use quote::{ToTokens, quote};
use syn::{ImplItem, Item, ItemImpl, Signature, parse_quote};

fn implementation<'a>(
    file: &'a syn::File,
    target: &str,
    trait_impl: bool,
) -> &'a ItemImpl {
    file.items
        .iter()
        .find_map(|item| {
            let Item::Impl(item) = item else { return None };
            (item.self_ty.to_token_stream().to_string() == target
                && item.trait_.is_some() == trait_impl)
                .then_some(item)
        })
        .expect("generated implementation")
}

fn signatures(item: &ItemImpl) -> Vec<String> {
    item.items
        .iter()
        .filter_map(|item| {
            let ImplItem::Fn(method) = item else {
                return None;
            };
            Some(method.sig.to_token_stream().to_string())
        })
        .collect()
}

fn expected(signatures: Vec<Signature>) -> Vec<String> {
    signatures
        .iter()
        .map(|signature| signature.to_token_stream().to_string())
        .collect()
}

#[test]
fn client_signatures_preserve_context_injection_effect_output_and_renaming() {
    let input = parse_quote! {
        impl Service {
            #[component_method(name = "wire-call")]
            pub async fn call(
                &self,
                ctx: GuestContext,
                value: u64,
            ) -> Result<TypedEffect<String>> {
                unreachable!()
            }
            pub fn read(&self, value: bool) -> Result<u32> { unreachable!() }
            fn private(&self) {}
        }
    };
    let tokens = crate::interface::expand(
        quote!(namespace = "test", name = "signature", version = 3),
        input,
    )
    .unwrap();
    let file: syn::File = syn::parse2(tokens).unwrap();
    let client = implementation(&file, "ServiceClient", false);
    assert_eq!(
        signatures(client),
        expected(vec![
            parse_quote! {
                fn in_context(
                    &self,
                    context: ::composition_compat::GuestContext
                ) -> Self
            },
            parse_quote! {
                fn new_at(
                    object: ::composition_compat::Object,
                    context: ::composition_compat::GuestContext,
                    interface: ::composition_compat::InterfaceId
                ) -> ::composition_compat::Result<Self>
            },
            parse_quote! {
                fn new(
                    object: ::composition_compat::Object,
                    context: ::composition_compat::GuestContext
                ) -> ::composition_compat::Result<Self>
            },
            parse_quote! {
                async fn call(
                    &self,
                    argument_1: u64
                ) -> ::composition_compat::Result<String>
            },
            parse_quote! {
                async fn read(
                    &self,
                    argument_0: bool
                ) -> ::composition_compat::Result<u32>
            },
        ])
    );
    let original = implementation(&file, "Service", false);
    let call = original
        .items
        .iter()
        .find_map(|item| {
            let ImplItem::Fn(method) = item else {
                return None;
            };
            (method.sig.ident == "call").then_some(method)
        })
        .unwrap();
    assert!(call.attrs.is_empty(), "wire辅助属性不能泄漏给rustc");
}

#[test]
fn generic_value_signature_preserves_where_clause_and_adds_only_value_bound() {
    let tokens = crate::value::expand(parse_quote! {
        struct Envelope<T: Clone> where T: PartialEq { value: T }
    })
    .unwrap();
    let file: syn::File = syn::parse2(tokens).unwrap();
    let item = implementation(&file, "Envelope < T >", true);
    let generics = &item.generics;
    let baseline: syn::Generics =
        parse_quote!(<T: Clone + ::composition_compat::ComponentValue>);
    assert_eq!(
        generics.params.to_token_stream().to_string(),
        baseline.params.to_token_stream().to_string()
    );
    let clause: syn::WhereClause = parse_quote!(where T: PartialEq);
    assert_eq!(
        generics.where_clause.to_token_stream().to_string(),
        clause.to_token_stream().to_string()
    );
    assert_eq!(
        signatures(item),
        expected(vec![
            parse_quote! {
                fn shape(
                    types: &mut ::std::collections::BTreeMap<
                        String,
                        ::composition_compat::Shape
                    >
                ) -> ::composition_compat::Shape
            },
            parse_quote! {
                fn into_value(self)
                    -> ::composition_compat::Result<::composition_compat::Value>
            },
            parse_quote! {
                fn from_value(
                    value: ::composition_compat::Value
                ) -> ::composition_compat::Result<Self>
            },
        ])
    );
}
