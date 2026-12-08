//! 字段分类与机械片段；依赖绑定使用序号，避免遮蔽业务字段。
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Expr, Field, FieldsNamed};

#[derive(Default)]
pub(super) struct FieldParts {
    pub inputs: Vec<TokenStream>,
    pub bindings: Vec<TokenStream>,
    pub dependencies: Vec<TokenStream>,
    pub resolve: Vec<TokenStream>,
    pub construct: Vec<TokenStream>,
    pub parameters: Vec<TokenStream>,
    pub parameter_types: Vec<TokenStream>,
    pub arguments: Vec<TokenStream>,
}

impl FieldParts {
    pub fn parse(fields: &FieldsNamed, portable: bool) -> syn::Result<Self> {
        let mut parts = Self::default();
        for (index, field) in fields.named.iter().enumerate() {
            parts.push(field, index, portable)?;
        }
        Ok(parts)
    }

    fn push(
        &mut self,
        field: &Field,
        index: usize,
        portable: bool,
    ) -> syn::Result<()> {
        let attrs = field
            .attrs
            .iter()
            .filter(|attr| {
                attr.path().is_ident("input")
                    || attr.path().is_ident("inject")
                    || attr.path().is_ident("state")
                    || attr.path().is_ident("config")
            })
            .collect::<Vec<_>>();
        if attrs.len() != 1 {
            return Err(syn::Error::new_spanned(
                field,
                "每个字段必须明确标记一次input、inject、state或config",
            ));
        }
        let attr = attrs[0];
        if attr.path().is_ident("config") {
            return self.config(field, attr, index, portable);
        }
        if attr.path().is_ident("state") {
            return self.state(field, attr, portable);
        }
        if attr.path().is_ident("input") {
            return self.input(field, attr, portable);
        }
        self.inject(field, attr, index, portable)
    }

    fn config(
        &mut self,
        field: &Field,
        attr: &syn::Attribute,
        index: usize,
        portable: bool,
    ) -> syn::Result<()> {
        let ty = config_type(field)?;
        let name = field.ident.as_ref().unwrap();
        if !portable {
            if !matches!(attr.meta, syn::Meta::Path(_)) {
                return Err(syn::Error::new_spanned(
                    attr,
                    "本地config使用Inputs中的单段ConfigBinding，不接受选项",
                ));
            }
            self.inputs.push(quote! {
                /// 宿主授予的单段Binder；真实激活后才绑定Reader。
                pub #name: ::composition_config::ConfigBinding<#ty>
            });
            self.construct.push(quote! { #name });
            self.resolve.push(quote! {
                let #name = inputs.#name.resolve(&owner).await?;
            });
            return Ok(());
        }
        let identity = expression_option(
            attr,
            "identity",
            "portable config只接受一个identity表达式",
        )?;
        let identity = identity.ok_or_else(|| {
            syn::Error::new_spanned(
                attr,
                "portable config需要identity指定明确的Binder依赖能力槽",
            )
        })?;
        let binding = format_ident!("__configuration_{index}");
        self.bindings.push(quote! {
            let #binding = ::composition_compat::Dependency::<
                ::composition_config::protocol::ConfigurationBinderClient
            >::at(#identity)?;
        });
        self.dependencies.push(quote! {
            ::composition_compat::Requirement {
                target: #binding.contract().clone(),
                presence: ::composition_compat::Presence::Required,
            }
        });
        self.parameters.push(quote! { #binding });
        self.parameter_types.push(quote! {
            ::composition_compat::Dependency<
                ::composition_config::protocol::ConfigurationBinderClient
            >
        });
        self.arguments.push(quote! { #binding.clone() });
        self.resolve.push(quote! {
            let #name = ::composition_config::ConfigRef::<#ty>::activate(
                ::composition_compat::portable::assembly::dependency::<
                    ::composition_config::protocol::ConfigurationBinderClient
                >(&dependencies, context.clone(), #binding.contract())?,
                context.clone(),
            ).await?;
        });
        self.construct.push(quote! { #name });
        Ok(())
    }

    fn state(
        &mut self,
        field: &Field,
        attr: &syn::Attribute,
        portable: bool,
    ) -> syn::Result<()> {
        if !portable {
            return Err(syn::Error::new_spanned(attr, "state需要portable装配"));
        }
        let create =
            expression_option(attr, "create", "state只接受一个create函数")?;
        let name = field.ident.as_ref().unwrap();
        self.construct.push(match create {
            Some(path) => quote! { #name: (#path)(&inputs)? },
            None => quote! {
                #name: ::std::default::Default::default()
            },
        });
        Ok(())
    }

    fn input(
        &mut self,
        field: &Field,
        attr: &syn::Attribute,
        portable: bool,
    ) -> syn::Result<()> {
        if !matches!(attr.meta, syn::Meta::Path(_)) {
            return Err(syn::Error::new_spanned(attr, "input不接受选项"));
        }
        let name = field.ident.as_ref().unwrap();
        let ty = &field.ty;
        let docs = field
            .attrs
            .iter()
            .filter(|attr| attr.path().is_ident("doc"));
        let boundary = if portable {
            "可部署数据输入；prepare拒绝能力，激活时克隆"
        } else {
            "可信宿主输入；每次激活克隆，不经过跨语言序列化"
        };
        self.inputs.push(quote! {
            #(#docs)*
            #[doc = #boundary]
            pub #name: #ty
        });
        self.construct.push(quote! { #name: inputs.#name.clone() });
        Ok(())
    }

    fn inject(
        &mut self,
        field: &Field,
        attr: &syn::Attribute,
        index: usize,
        portable: bool,
    ) -> syn::Result<()> {
        let identity = expression_option(
            attr,
            "identity",
            "inject只接受一个identity表达式",
        )?;
        let name = field.ident.as_ref().unwrap();
        let (ty, optional) = injection_type(&field.ty)?;
        let presence = if optional {
            quote! { ::composition_compat::Presence::Optional }
        } else {
            quote! { ::composition_compat::Presence::Required }
        };
        let binding = format_ident!("__dependency_{index}");
        let resolved = format_ident!("__resolved_dependency_{index}");
        let create = match identity {
            Some(expr) => quote! {
                ::composition_compat::Dependency::<#ty>::at(#expr)?
            },
            None => quote! { ::composition_compat::Dependency::<#ty>::new()? },
        };
        // identity仅在prepare求值；声明和后续resolve共用此绑定。
        self.bindings.push(quote! { let #binding = #create; });
        self.dependencies.push(quote! {
            ::composition_compat::Requirement {
                target: #binding.contract().clone(),
                presence: #presence,
            }
        });
        self.parameters.push(quote! { #binding });
        self.parameter_types.push(quote! {
            ::composition_compat::Dependency<#ty>
        });
        self.arguments.push(quote! { #binding.clone() });
        self.resolve.push(if portable {
            let helper = if optional {
                format_ident!("optional_dependency")
            } else {
                format_ident!("dependency")
            };
            quote! {
                let #resolved =
                    ::composition_compat::portable::assembly::#helper::<#ty>(
                        &dependencies, context.clone(), #binding.contract(),
                    )?;
            }
        } else if optional {
            quote! { let #resolved = #binding.resolve_optional(&owner).await?; }
        } else {
            quote! { let #resolved = #binding.resolve(&owner).await?; }
        });
        self.construct.push(quote! { #name: #resolved });
        Ok(())
    }
}

fn injection_type(ty: &syn::Type) -> syn::Result<(&syn::Type, bool)> {
    let syn::Type::Path(path) = ty else {
        return Ok((ty, false));
    };
    let Some(segment) = path.path.segments.last() else {
        return Ok((ty, false));
    };
    if segment.ident != "Option" {
        return Ok((ty, false));
    }
    let syn::PathArguments::AngleBracketed(arguments) = &segment.arguments
    else {
        return Err(syn::Error::new_spanned(ty, "inject需要Option<Client>"));
    };
    if arguments.args.len() != 1 {
        return Err(syn::Error::new_spanned(ty, "inject需要Option<Client>"));
    }
    let syn::GenericArgument::Type(inner) = &arguments.args[0] else {
        return Err(syn::Error::new_spanned(ty, "inject需要Option<Client>"));
    };
    if injection_type(inner)?.1 {
        return Err(syn::Error::new_spanned(
            ty,
            "inject只接受一层Option<Client>",
        ));
    }
    Ok((inner, true))
}

/// config字段只接受明确的ConfigRef<T>，不猜测别名或容器内部语义。
fn config_type(field: &Field) -> syn::Result<&syn::Type> {
    if let syn::Type::Path(path) = &field.ty
        && let Some(segment) = path.path.segments.last()
        && segment.ident == "ConfigRef"
        && let syn::PathArguments::AngleBracketed(arguments) =
            &segment.arguments
        && arguments.args.len() == 1
        && let syn::GenericArgument::Type(ty) = &arguments.args[0]
    {
        return Ok(ty);
    }
    Err(syn::Error::new_spanned(
        &field.ty,
        "config字段必须使用ConfigRef<T>",
    ))
}

/// state/inject选项共用严格的单表达式解析，不接受重复或未知选项。
fn expression_option(
    attr: &syn::Attribute,
    key: &str,
    error: &str,
) -> syn::Result<Option<Expr>> {
    let mut expression = None;
    if !matches!(attr.meta, syn::Meta::Path(_)) {
        attr.parse_nested_meta(|meta| {
            if !meta.path.is_ident(key) || expression.is_some() {
                return Err(meta.error(error));
            }
            expression = Some(meta.value()?.parse()?);
            Ok(())
        })?;
    }
    Ok(expression)
}
