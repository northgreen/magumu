//! portable装配只替换机械传输边界，字段和依赖仍来自同一派生模型
use proc_macro2::TokenStream;
use quote::quote;
use syn::{DeriveInput, Expr};

pub struct Parts<'a> {
    pub input: &'a DeriveInput,
    pub inputs_name: &'a syn::Ident,
    pub inputs: &'a [TokenStream],
    pub bindings: &'a [TokenStream],
    pub clones: &'a [TokenStream],
    pub dependencies: &'a [TokenStream],
    pub resolve: &'a [TokenStream],
    pub construct: &'a [TokenStream],
    pub contracts: TokenStream,
    pub initialize: Option<Expr>,
    pub exports: Option<Expr>,
    pub children: Option<Expr>,
    pub input_name: Option<syn::LitStr>,
}
pub fn generate(parts: Parts<'_>) -> TokenStream {
    let Parts {
        input,
        inputs_name,
        inputs,
        bindings,
        clones,
        dependencies,
        resolve,
        construct,
        contracts,
        initialize,
        exports,
        children,
        input_name,
    } = parts;
    let (name, visibility) = (&input.ident, &input.vis);
    let initialize = match initialize {
        Some(path) => quote! { (#path)(instance, context.clone()).await? },
        None => quote! { ::composition_compat::portable::CallEffect::read(instance) },
    };
    let exports = match exports {
        Some(path) => quote! { (#path)(::std::rc::Rc::new(instance), context.clone()) },
        None => quote! { context.publish_at(::std::rc::Rc::new(instance),
        provided[0].clone()).map(|object| vec![object]) },
    };
    let children = children.unwrap_or_else(|| syn::parse_quote!(Vec::new()));
    let input_identity = input_name.map(|name| {
        quote! {
            #[component_value(name = #name, version = 1)]
        }
    });
    quote! {
        /// 可部署纯数据输入；能力由同源inject声明单独授予
        #[derive(Clone, ::composition_compat::ComponentValue)]
        #input_identity
        #visibility struct #inputs_name { #(#inputs,)* }
        impl ::composition_compat::portable::assembly::PortableAssembly for #name {
            type Inputs = #inputs_name;
            fn prepare_portable(inputs: Self::Inputs)
                -> ::composition_compat::Result<
                    ::composition_compat::portable::assembly::PreparedComponent> {
                #(#bindings)*
                let provided = #contracts;
                let children = #children;
                ::composition_compat::portable::assembly::PreparedComponent::new(
                    inputs.clone(), provided.clone(), vec![#(#dependencies,)*],
                    children, move |context, dependencies| {
                        let (inputs, provided) = (inputs.clone(), provided.clone());
                        #(#clones)*
                        Box::pin(async move {
                            let _ = (&inputs, &dependencies);
                            #(#resolve)*
                            let instance = Self { #(#construct,)* };
                            let effect = #initialize;
                            Ok(effect.map(|instance| {
                                let objects = #exports?;
                                Ok(::composition_compat::Value::List(objects.into_iter()
                                    .map(|object| object.into_value()).collect()))
                            }))
                        })
                    },
                )
            }
        }
    }
}
