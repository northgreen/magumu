//! 声明歧义在prepare代码生成前拒绝；合法输入保留动态绑定与具名生命周期入口
use super::assembly::expand;
use syn::parse_quote;
#[test]
fn rejects_ambiguous_fields_and_invalid_assembly_options() {
    for input in [
        parse_quote! {struct Bad{client:Client}},
        parse_quote! {struct Bad{#[inject]#[input]client:Client}},
        parse_quote! {struct Bad{#[inject(other=1)]client:Client}},
        parse_quote! {struct Bad{#[input(default)]value:String}},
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
