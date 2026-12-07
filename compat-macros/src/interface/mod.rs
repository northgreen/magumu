//! 接口生成装配：先校验输入，再合并各阶段的具名片段
mod client;
mod contract;
mod dispatch;
mod method;
mod parse;
mod shared;

use std::collections::BTreeSet;

use proc_macro2::TokenStream;
use quote::quote;
use syn::{ItemImpl, Visibility};

use method::Method;

#[derive(Default)]
struct Methods {
    descriptions: Vec<TokenStream>,
    portable_descriptions: Vec<TokenStream>,
    arms: Vec<TokenStream>,
    portable_arms: Vec<TokenStream>,
    clients: Vec<TokenStream>,
    shared_arms: Vec<TokenStream>,
}

pub(crate) fn expand(
    args: TokenStream,
    mut item: ItemImpl,
) -> syn::Result<TokenStream> {
    let identity = parse::identity(args, &item)?;
    let client_name = parse::client_name(&item)?;
    let methods = methods(&mut item, identity.portable)?;
    let ty = &item.self_ty;
    let contract = contract::declarations(
        &identity,
        &methods.descriptions,
        &methods.portable_descriptions,
    );
    let dispatch = if identity.portable {
        shared::local(&methods.shared_arms)
    } else {
        dispatch::local(&methods.arms)
    };
    let portable_dispatch = dispatch::portable(&methods.portable_arms);
    let export = if identity.portable {
        quote! {}
    } else {
        dispatch::export()
    };
    let client = if identity.portable {
        shared::client(&client_name, ty, &methods.clients)
    } else {
        client::declaration(&client_name, ty, &methods.clients)
    };
    let shared = identity
        .portable
        .then(|| shared::implementation(ty, &methods.shared_arms));
    Ok(quote! {
        #item
        impl ::composition_compat::ExportObject for #ty {
            #contract
            #portable_dispatch
            #dispatch
            #export
        }
        #client
        #shared
    })
}

fn methods(item: &mut ItemImpl, portable: bool) -> syn::Result<Methods> {
    let mut labels = BTreeSet::new();
    let mut methods = Methods::default();
    for member in &mut item.items {
        let syn::ImplItem::Fn(method) = member else {
            continue;
        };
        if !matches!(method.vis, Visibility::Public(_)) {
            continue;
        }
        let label = parse::method_label(method, &mut labels)?;
        // 公共方法说明同时属于源码实现与生成客户端，不只给客户端留通用转发说明
        let docs = method
            .attrs
            .iter()
            .filter(|attribute| attribute.path().is_ident("doc"))
            .collect::<Vec<_>>();
        let signature = &method.sig;
        let method = Method::parse(signature, label)?;
        if portable {
            shared::validate(&method, signature)?;
        }
        methods.push(&method, &docs);
    }
    Ok(methods)
}

impl Methods {
    fn push(&mut self, method: &Method<'_>, docs: &[&syn::Attribute]) {
        let description = method.description();
        if method.portable() {
            self.portable_descriptions.push(description.clone());
            self.portable_arms.push(dispatch::portable_arm(method));
        }
        self.descriptions.push(description);
        self.arms.push(dispatch::local_arm(method));
        self.clients.push(client::method(method, docs));
        self.shared_arms.push(shared::arm(method));
    }
}
