//! 属性诊断直接调用派生入口，确保非法属性不会被忽略
use crate::value::expand as derive;
use quote::quote;
use syn::{DeriveInput, parse_quote};

#[test]
fn stable_identity_requires_complete_unique_valid_options() {
    let invalid: Vec<DeriveInput> = vec![
        parse_quote! { #[component_value] struct D; },
        parse_quote! { #[component_value()] struct D; },
        parse_quote! { #[component_value(name = "dto")] struct D; },
        parse_quote! { #[component_value(version = 1)] struct D; },
        parse_quote! { #[component_value(name = "", version = 1)] struct D; },
        parse_quote! { #[component_value(name = "bad/name", version = 1)] struct D; },
        parse_quote! { #[component_value(name = "空", version = 1)] struct D; },
        parse_quote! { #[component_value(name = "dto", version = 0)] struct D; },
        parse_quote! { #[component_value(name = "dto", version = -1)] struct D; },
        parse_quote! { #[component_value(name = "dto", version = 4294967296)] struct D; },
        parse_quote! { #[component_value(name = "dto", version = 1u32)] struct D; },
        parse_quote! { #[component_value(name = "dto", version = "1")] struct D; },
        parse_quote! { #[component_value(name = "dto", name = "dto", version = 1)] struct D; },
        parse_quote! { #[component_value(name = "dto", version = 1, version = 1)] struct D; },
        parse_quote! { #[component_value(name = "dto", version = 1, other = true)] struct D; },
        parse_quote! {
            #[component_value(name = "dto", version = 1)]
            #[component_value(name = "dto", version = 1)]
            struct D;
        },
        parse_quote! { struct D { #[component_value(name = "dto", version = 1)] field: bool } },
        parse_quote! { enum D { #[component_value(name = "dto", version = 1)] Case } },
        parse_quote! { enum D { Case(#[component_value(name = "dto", version = 1)] bool) } },
        parse_quote! { #[component_value(name = "dto", version = 1)] struct D<T>(T); },
    ];
    for input in invalid {
        assert!(
            derive(input.clone()).is_err(),
            "accepted: {}",
            quote!(#input)
        );
    }
}

#[test]
fn generic_defaults_and_explicit_recursive_identity_expand() {
    for input in [
        parse_quote! { struct D<T> { field: T } },
        parse_quote! {
            #[component_value(name = "test.dto", version = 2)]
            struct D { next: Option<Box<D>> }
        },
    ] {
        assert!(derive(input).is_ok());
    }
}
