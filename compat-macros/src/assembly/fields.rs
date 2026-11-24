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

    fn push(&mut self, field: &Field, index: usize, portable: bool) -> syn::Result<()> {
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
            return self.state(field, attr, portable);
        }
        if attr.path().is_ident("input") {
            return self.input(field, attr, portable);
        }
        self.inject(field, attr, index, portable)
    }

    fn state(&mut self, field: &Field, attr: &syn::Attribute, portable: bool) -> syn::Result<()> {
        if !portable {
            return Err(syn::Error::new_spanned(attr, "state需要portable装配"));
        }
        let create = expression_option(attr, "create", "state只接受一个create函数")?;
        let name = field.ident.as_ref().unwrap();
        self.construct.push(match create {
            Some(path) => quote! { #name: (#path)(&inputs)? },
            None => quote! {
                #name: ::std::default::Default::default()
            },
        });
        Ok(())
    }

    fn input(&mut self, field: &Field, attr: &syn::Attribute, portable: bool) -> syn::Result<()> {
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
        let identity = expression_option(attr, "identity", "inject只接受一个identity表达式")?;
        let name = field.ident.as_ref().unwrap();
        let ty = &field.ty;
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
        self.dependencies
            .push(quote! { #binding.contract().clone() });
        self.parameters.push(quote! { #binding });
        self.parameter_types.push(quote! {
            ::composition_compat::Dependency<#ty>
        });
        self.arguments.push(quote! { #binding.clone() });
        self.resolve.push(if portable {
            quote! {
                let #resolved =
                    ::composition_compat::portable::assembly::dependency::<#ty>(
                        &dependencies, context.clone(), #binding.contract(),
                    )?;
            }
        } else {
            quote! { let #resolved = #binding.resolve(&owner).await?; }
        });
        self.construct.push(quote! { #name: #resolved });
        Ok(())
    }
}

/// state/inject选项共用严格的单表达式解析，不接受重复或未知选项。
fn expression_option(attr: &syn::Attribute, key: &str, error: &str) -> syn::Result<Option<Expr>> {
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
