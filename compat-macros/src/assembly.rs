//! 装配派生只生成机械绑定；初始化与多接口导出使用明确具名函数
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Expr, Fields, Type};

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
    // 先完整校验结构和选项组合，再生成任何阶段片段，避免半接受声明
    let mut initialize: Option<Expr> = None;
    let mut exports: Option<Expr> = None;
    let mut async_exports = false;
    let mut contracts: Option<Expr> = None;
    let mut identity: Option<Expr> = None;
    let mut portable = false;
    let mut children: Option<Expr> = None;
    let mut input_name: Option<syn::LitStr> = None;
    for attr in input
        .attrs
        .iter()
        .filter(|a| a.path().is_ident("component"))
    {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("input_name") {
                if input_name.is_some() {
                    return Err(meta.error("重复input_name"));
                }
                input_name = Some(meta.value()?.parse()?);
                return Ok(());
            }
            if meta.path.is_ident("portable") {
                if portable {
                    return Err(meta.error("重复portable选项"));
                }
                portable = true;
                return Ok(());
            }
            let target = if meta.path.is_ident("initialize") {
                &mut initialize
            } else if meta.path.is_ident("exports") || meta.path.is_ident("exports_async") {
                async_exports = meta.path.is_ident("exports_async");
                &mut exports
            } else if meta.path.is_ident("contracts") {
                &mut contracts
            } else if meta.path.is_ident("identity") {
                &mut identity
            } else if meta.path.is_ident("children") {
                &mut children
            } else {
                return Err(meta.error("未知装配选项"));
            };
            if target.is_some() {
                return Err(meta.error("重复装配选项"));
            }
            *target = Some(meta.value()?.parse()?);
            Ok(())
        })?;
    }
    if exports.is_some() != contracts.is_some() {
        return Err(syn::Error::new_spanned(
            &input,
            "多接口必须同时声明contracts与exports",
        ));
    }
    if exports.is_some() && identity.is_some() {
        return Err(syn::Error::new_spanned(&input, "多接口身份由contracts提供"));
    }
    if (children.is_some() || input_name.is_some()) && !portable {
        return Err(syn::Error::new_spanned(
            &input,
            "children/input_name需要portable装配",
        ));
    }
    if portable && async_exports {
        return Err(syn::Error::new_spanned(
            &input,
            "portable导出只发布处理器，异步工作放到initialize",
        ));
    }
    let name = &input.ident;
    let visibility = &input.vis;
    let inputs_name = format_ident!("{}Inputs", name);
    let mut inputs = Vec::new();
    let mut bindings = Vec::new();
    let mut clones = Vec::new();
    let mut dependency_contracts = Vec::new();
    let mut resolve = Vec::new();
    let mut construct = Vec::new();
    for (index, field) in fields.named.iter().enumerate() {
        let field_name = field.ident.as_ref().unwrap();
        let ty: &Type = &field.ty;
        let attrs = field
            .attrs
            .iter()
            .filter(|attr| {
                attr.path().is_ident("input")
                    || attr.path().is_ident("inject")
                    || attr.path().is_ident("state")
            })
            .collect::<Vec<_>>();
        if attrs.len() != 1 {
            return Err(syn::Error::new_spanned(
                field,
                "每个字段必须明确标记一次input或inject",
            ));
        }
        let attr = attrs[0];
        if attr.path().is_ident("state") {
            if !portable {
                return Err(syn::Error::new_spanned(attr, "state需要portable装配"));
            }
            let mut create: Option<Expr> = None;
            if !matches!(attr.meta, syn::Meta::Path(_)) {
                attr.parse_nested_meta(|meta| {
                    if !meta.path.is_ident("create") || create.is_some() {
                        return Err(meta.error("state只接受一个create函数"));
                    }
                    create = Some(meta.value()?.parse()?);
                    Ok(())
                })?;
            }
            construct.push(match create {
                Some(path) => quote! { #field_name: (#path)(&inputs)? },
                None => quote! { #field_name: ::std::default::Default::default() },
            });
            continue;
        }
        if attr.path().is_ident("input") {
            if !matches!(attr.meta, syn::Meta::Path(_)) {
                return Err(syn::Error::new_spanned(attr, "input不接受选项"));
            }
            let docs = field
                .attrs
                .iter()
                .filter(|attr| attr.path().is_ident("doc"));
            let boundary = if portable {
                "可部署数据输入；prepare拒绝能力，激活时克隆"
            } else {
                "可信宿主输入；每次激活克隆，不经过跨语言序列化"
            };
            inputs.push(quote! {
                #(#docs)*
                #[doc = #boundary]
                pub #field_name: #ty
            });
            construct.push(quote! {#field_name:inputs.#field_name.clone()});
            continue;
        }
        let mut binding_identity: Option<Expr> = None;
        if !matches!(attr.meta, syn::Meta::Path(_)) {
            attr.parse_nested_meta(|meta| {
                if !meta.path.is_ident("identity") || binding_identity.is_some() {
                    return Err(meta.error("inject只接受一个identity表达式"));
                }
                binding_identity = Some(meta.value()?.parse()?);
                Ok(())
            })?;
        }
        let binding = format_ident!("__dependency_{index}");
        let create = match binding_identity {
            Some(expr) => quote! {::composition_compat::Dependency::<#ty>::at(#expr)?},
            None => quote! {::composition_compat::Dependency::<#ty>::new()?},
        };
        // identity表达式仅在prepare求值，声明和后续resolve共用此绑定
        bindings.push(quote! {let #binding=#create;});
        clones.push(quote! {let #binding=#binding.clone();});
        dependency_contracts.push(quote! {#binding.contract().clone()});
        if portable {
            resolve.push(quote! {
                let #field_name = ::composition_compat::portable::assembly::dependency::<#ty>(
                    &dependencies, context.clone(), #binding.contract())?;
            });
        } else {
            resolve.push(quote! {let #field_name=#binding.resolve(&owner).await?;});
        }
        construct.push(quote! {#field_name});
    }
    let contract_expr = if let Some(expr) = contracts {
        quote! {#expr}
    } else if let Some(expr) = identity {
        quote! {vec![<Self as ::composition_compat::ExportObject>::contract_at(#expr)]}
    } else {
        quote! {vec![<Self as ::composition_compat::ExportObject>::contract()]}
    };
    if portable {
        return Ok(crate::portable_assembly::generate(
            crate::portable_assembly::Parts {
                input: &input,
                inputs_name: &inputs_name,
                inputs: &inputs,
                bindings: &bindings,
                clones: &clones,
                dependencies: &dependency_contracts,
                resolve: &resolve,
                construct: &construct,
                contracts: contract_expr,
                initialize,
                exports,
                children,
                input_name,
            },
        ));
    }
    let initialize = initialize.map(|path| {
        quote! {
            let instance = (#path)(instance, owner.clone(), executor.clone()).await?;
        }
    });
    let export = if let Some(path) = exports {
        if async_exports {
            quote! {(#path)(::std::rc::Rc::new(instance),owner,executor).await}
        } else {
            quote! {(#path)(::std::rc::Rc::new(instance),owner,executor)}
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
    };
    Ok(quote! {
        /// 可信宿主装配输入；不保存本次激活状态，也不要求Send或Serialize
        #[derive(Clone)]
        #visibility struct #inputs_name {
            #(#inputs,)*
        }
        impl ::composition_host::ComponentAssembly for #name {
            type Inputs = #inputs_name;
            fn prepare(
                inputs: Self::Inputs,
            ) -> ::composition_compat::Result<::composition_host::PreparedAssembly> {
                #(#bindings)*
                let provided = #contract_expr;
                ::composition_host::PreparedAssembly::new(
                    provided.clone(),
                    vec![#(#dependency_contracts,)*],
                    move |owner, executor| {
                        let inputs = inputs.clone();
                        #(#clones)*
                        let provided = provided.clone();
                        Box::pin(async move {
                            let _ = (&inputs, &provided);
                            #(#resolve)*
                            let instance = Self { #(#construct,)* };
                            #initialize
                            #export
                        })
                    },
                )
            }
        }
    })
}
