//! 声明歧义在prepare代码生成前拒绝；合法输入保留动态绑定与具名生命周期入口
use super::assembly::expand;
use syn::parse_quote;
#[test]
fn rejects_ambiguous_fields_and_invalid_assembly_options() {
    for input in [
        parse_quote! {struct Bad{client:Client}},
        parse_quote! {struct Bad{#[inject]#[input]client:Client}},
        parse_quote! {struct Bad{#[inject(other=1)]client:Client}},
        parse_quote! {struct Bad{#[inject]client:Option<Option<Client>>}},
        parse_quote! {struct Bad{#[inject]client:Option<Client, Other>}},
        parse_quote! {struct Bad{#[inject]client:Option<'static>}},
        parse_quote! {struct Bad{#[input(default)]value:String}},
        parse_quote! {struct Bad{settings:ConfigRef<Config>}},
        parse_quote! {struct Bad{#[config]settings:Option<ConfigRef<Config>>}},
        parse_quote! {struct Bad{#[config]settings:ConfigRef<Config, Other>}},
        parse_quote! {struct Bad{#[config(namespace="other")]c:ConfigRef<C>}},
        parse_quote! {
            #[component(portable)]struct Bad{#[config]c:ConfigRef<C>}
        },
        parse_quote! {struct Bad<T>{#[input]value:T}},
        parse_quote! {struct Bad(String);},
        parse_quote! {enum Bad{One}},
        parse_quote! {#[component(exports=export)]struct Bad{}},
        parse_quote! {#[component(contracts=contracts)]struct Bad{}},
        parse_quote! {
            #[component(identity = id, contracts = contracts, exports = export)]
            struct Bad {}
        },
        parse_quote! {
            #[component(initialize = init, initialize = other)]
            struct Bad {}
        },
        parse_quote! {#[component(unknown=true)]struct Bad{}},
    ] {
        assert!(expand(input).is_err());
    }
}

#[test]
fn optional_injection_unwraps_clients_and_freezes_identity_once() {
    for portable in [false, true] {
        let mut input: syn::DeriveInput = parse_quote! {
            struct Service {
                #[inject(identity = choose_identity(&inputs))]
                client: std::option::Option<Client>,
                #[inject]
                required: Client,
            }
        };
        if portable {
            input.attrs.push(parse_quote!(#[component(portable)]));
        }
        let tokens = expand(input).unwrap();
        syn::parse2::<syn::File>(tokens.clone()).unwrap();
        let output = tokens.to_string();
        assert_eq!(output.matches("choose_identity").count(), 1);
        assert!(output.contains("Dependency :: < Client >"));
        assert!(output.contains("Presence :: Optional"));
        assert!(output.contains("Presence :: Required"));
        assert!(!output.contains("Dependency :: < std :: option :: Option"));
        if portable {
            assert!(output.contains("optional_dependency :: < Client >"));
            assert!(output.contains("Option < :: composition_compat"));
        } else {
            assert!(output.contains("resolve_optional"));
        }
    }
}
#[test]
fn accepts_explicit_inputs_dynamic_bindings_and_named_lifecycle_hooks() {
    let input = parse_quote! {
        #[component(
            initialize = initialize,
            contracts = contracts(&inputs),
            exports = export,
        )]
        struct Service {
            #[input]
            config: Config,
            #[inject(identity = inputs.config.identity())]
            client: Client,
        }
    };
    let output = expand(input).unwrap().to_string();
    assert!(output.contains("ComponentAssembly"));
    assert!(output.contains("PreparedAssembly"));
    assert!(output.contains("resolve"));
}

#[test]
fn inputs_preserve_domain_docs_without_helper_attributes() {
    let input = parse_quote! {
        struct Service {
            /// 每轮允许的最大请求数，必须大于零
            #[input]
            quota: usize,
            #[inject]
            client: Client,
        }
    };
    let output: syn::File = syn::parse2(expand(input).unwrap()).unwrap();
    let inputs = output
        .items
        .iter()
        .find_map(|item| match item {
            syn::Item::Struct(item) if item.ident == "ServiceInputs" => {
                Some(item)
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(inputs.fields.len(), 1);
    let field = inputs.fields.iter().next().unwrap();
    assert_eq!(field.ident.as_ref().unwrap(), "quota");
    assert!(field.attrs.iter().all(|attr| attr.path().is_ident("doc")));
    let docs = field
        .attrs
        .iter()
        .map(|attr| quote::quote!(#attr).to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(docs.contains("每轮允许的最大请求数，必须大于零"));
    assert!(docs.contains("每次激活克隆"));
}
