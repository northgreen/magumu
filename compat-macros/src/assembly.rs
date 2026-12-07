//! 装配派生先解析属性和字段，再生成对应部署入口。
mod fields;
mod options;

use fields::FieldParts;
use options::Options;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Fields};

pub fn expand(input: DeriveInput) -> syn::Result<TokenStream> {
    if !input.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(
            &input.generics,
            "装配派生需要具体类型",
        ));
    }
    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new_spanned(&input, "装配派生只接受结构体"));
    };
    let Fields::Named(fields) = &data.fields else {
        return Err(syn::Error::new_spanned(
            &data.fields,
            "装配派生需要具名字段",
        ));
    };
    let options = Options::parse(&input)?;
    let parts = FieldParts::parse(fields, options.portable)?;
    let inputs_name = format_ident!("{}Inputs", input.ident);
    let contracts = contracts(&options);
    if options.portable {
        return Ok(crate::portable_assembly::generate(
            crate::portable_assembly::Parts {
                input: &input,
                inputs_name: &inputs_name,
                inputs: &parts.inputs,
                bindings: &parts.bindings,
                dependencies: &parts.dependencies,
                resolve: &parts.resolve,
                construct: &parts.construct,
                parameters: &parts.parameters,
                parameter_types: &parts.parameter_types,
                arguments: &parts.arguments,
                contracts,
                initialize: options.initialize,
                exports: options.exports,
                children: options.children,
                input_name: options.input_name,
            },
        ));
    }
    Ok(local(&input, &inputs_name, parts, options, contracts))
}

fn contracts(options: &Options) -> TokenStream {
    if let Some(expr) = &options.contracts {
        quote! { #expr }
    } else if let Some(expr) = &options.identity {
        quote! {
            vec![
                <Self as ::composition_compat::ExportObject>::contract_at(#expr)
            ]
        }
    } else {
        quote! {
            vec![<Self as ::composition_compat::ExportObject>::contract()]
        }
    }
}

/// 本地工厂仅克隆并转交；解析、初始化和导出集中在具名激活函数。
fn local(
    input: &DeriveInput,
    inputs_name: &syn::Ident,
    parts: FieldParts,
    options: Options,
    contracts: TokenStream,
) -> TokenStream {
    let name = &input.ident;
    let visibility = &input.vis;
    let FieldParts {
        inputs,
        bindings,
        dependencies,
        resolve,
        construct,
        parameters,
        parameter_types,
        arguments,
        ..
    } = parts;
    let initialize = options.initialize.map(|path| {
        quote! {
            let instance =
                (#path)(instance, owner.clone(), executor.clone()).await?;
        }
    });
    let export = local_exports(&options.exports, options.async_exports);
    quote! {
        /// 可信宿主装配输入；不保存激活状态，也不要求Send或Serialize
        #[derive(Clone)]
        #visibility struct #inputs_name {
            #(#inputs,)*
        }
        impl #name {
            /// 使用冻结依赖完成本次激活，不重新计算身份。
            async fn __composition_assembly_activate(
                inputs: #inputs_name,
                owner: ::composition_compat::GuestContext,
                executor: ::composition_compat::LocalExecutor,
                provided: Vec<::composition_compat::Contract>,
                (#(#parameters,)*): (#(#parameter_types,)*),
            ) -> ::composition_compat::Result<
                Vec<::composition_compat::Object>
            > {
                let _ = (&inputs, &provided);
                #(#resolve)*
                let instance = #name { #(#construct,)* };
                #initialize
                #export
            }
        }
        impl ::composition_host::ComponentAssembly for #name {
            type Inputs = #inputs_name;
            fn prepare(
                inputs: Self::Inputs,
            ) -> ::composition_compat::Result<
                ::composition_host::PreparedAssembly
            > {
                #(#bindings)*
                let provided = #contracts;
                ::composition_host::PreparedAssembly::new(
                    provided.clone(),
                    vec![#(#dependencies,)*],
                    move |owner, executor| Box::pin(
                        Self::__composition_assembly_activate(
                            inputs.clone(), owner, executor, provided.clone(),
                            (#(#arguments,)*),
                        )
                    ),
                )
            }
        }
    }
}

fn local_exports(path: &Option<syn::Expr>, asynchronous: bool) -> TokenStream {
    if let Some(path) = path {
        let await_call = asynchronous.then(|| quote! { .await });
        quote! {
            (#path)(::std::rc::Rc::new(instance), owner, executor)#await_call
        }
    } else {
        quote! {
            Ok(vec![::composition_compat::ExportObject::export_owned(
                ::std::rc::Rc::new(instance),
                &executor,
                owner.core_owner(),
                provided[0].interface.clone(),
            )?])
        }
    }
}
