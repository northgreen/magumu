//! 目标语言无关的描述和分派代码生成
use proc_macro::TokenStream;
mod assembly;
#[cfg(test)]
mod assembly_tests;
#[cfg(test)]
mod interface_tests;
mod native;
#[proc_macro_derive(Component, attributes(inject, input, component))]
pub fn derive_component(input: TokenStream) -> TokenStream {
    assembly::expand(parse_macro_input!(input as DeriveInput))
        .unwrap_or_else(|error| error.into_compile_error())
        .into()
}
#[proc_macro_attribute]
pub fn native_interface(args: TokenStream, input: TokenStream) -> TokenStream {
    native::expand(args.into(), parse_macro_input!(input as ItemImpl))
        .unwrap_or_else(|e| e.into_compile_error())
        .into()
}
use quote::{format_ident, quote};
use syn::{
    Data, DeriveInput, Fields, FnArg, GenericArgument, ItemImpl, PathArguments, ReturnType, Type,
    parse_macro_input, parse_quote,
};

#[proc_macro_derive(ComponentValue)]
pub fn derive_value(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    derive(input)
        .unwrap_or_else(|e| e.into_compile_error())
        .into()
}
fn derive(input: DeriveInput) -> syn::Result<proc_macro2::TokenStream> {
    let name = &input.ident;
    let mut generics = input.generics.clone();
    for parameter in generics.type_params_mut() {
        parameter
            .bounds
            .push(parse_quote!(::composition_compat::ComponentValue));
    }
    let (impl_g, type_g, where_c) = generics.split_for_impl();
    let type_name = quote!(::std::any::type_name::<Self>().to_owned());
    let (shape, encode, decode) = match &input.data {
        Data::Struct(data) => {
            let (names, types) = fields(&data.fields);
            let len = names.len();
            let bindings = names
                .iter()
                .map(|n| format_ident!("field_{n}"))
                .collect::<Vec<_>>();
            let keys = names.iter().map(ToString::to_string).collect::<Vec<_>>();
            let indexes = (0..names.len()).map(syn::Index::from).collect::<Vec<_>>();
            let accesses = if matches!(data.fields, Fields::Named(_)) {
                names.iter().map(|n| quote!(self.#n)).collect::<Vec<_>>()
            } else {
                indexes.iter().map(|n| quote!(self.#n)).collect()
            };
            let construct = construct(quote!(Self), &data.fields, &names, &bindings);
            let shape = record_shape(&keys, &types);
            let encode = quote! {
                Ok(::composition_compat::Value::Record {
                    type_name: #type_name,
                    fields: ::std::collections::BTreeMap::from([
                        #((#keys.into(), ::composition_compat::ComponentValue::into_value(#accesses)?)),*
                    ])
                })
            };
            let decode = quote! {
                let ::composition_compat::Value::Record { type_name, mut fields } = value else {
                    return Err(::composition_compat::Error::ValueType(stringify!(#name)));
                };
                if type_name.as_str() != ::std::any::type_name::<Self>() || fields.len() != #len {
                    return Err(::composition_compat::Error::ValueType(stringify!(#name)));
                }
                #(
                    let #bindings = <#types as ::composition_compat::ComponentValue>::from_value(
                        fields.remove(#keys).ok_or(::composition_compat::Error::ValueType(#keys))?
                    )?;
                )*
                Ok(#construct)
            };
            (shape, encode, decode)
        }
        Data::Enum(data) => {
            let mut shapes = vec![];
            let mut encodes = vec![];
            let mut decodes = vec![];
            for variant in &data.variants {
                let v = &variant.ident;
                let case = v.to_string();
                let (names, types) = fields(&variant.fields);
                let bindings = names
                    .iter()
                    .map(|n| format_ident!("field_{n}"))
                    .collect::<Vec<_>>();
                let keys = names.iter().map(ToString::to_string).collect::<Vec<_>>();
                let len = names.len();
                let pattern = construct(quote!(Self::#v), &variant.fields, &names, &bindings);
                let shape = record_shape(&keys, &types);
                shapes.push(quote!((#case.into(),#shape)));
                encodes.push(quote! {
                    #pattern => Ok(::composition_compat::Value::Variant {
                        type_name: #type_name,
                        case: #case.into(),
                        value: Box::new(::composition_compat::Value::Map(
                            ::std::collections::BTreeMap::from([
                                #((#keys.into(), ::composition_compat::ComponentValue::into_value(#bindings)?)),*
                            ])
                        ))
                    })
                });
                decodes.push(quote! {
                    #case => {
                        let ::composition_compat::Value::Map(mut fields) = *payload else {
                            return Err(::composition_compat::Error::ValueType(#case));
                        };
                        if fields.len() != #len {
                            return Err(::composition_compat::Error::ValueType(#case));
                        }
                        #(
                            let #bindings = <#types as ::composition_compat::ComponentValue>::from_value(
                                fields.remove(#keys).ok_or(::composition_compat::Error::ValueType(#keys))?
                            )?;
                        )*
                        Ok(#pattern)
                    }
                });
            }
            (
                quote!(::composition_compat::Shape::Variant(::std::collections::BTreeMap::from([#(#shapes),*]))),
                quote!(match self{#(#encodes),*}),
                quote! {
                    let ::composition_compat::Value::Variant { type_name, case, value: payload } = value else {
                        return Err(::composition_compat::Error::ValueType(stringify!(#name)));
                    };
                    if type_name.as_str() != ::std::any::type_name::<Self>() {
                        return Err(::composition_compat::Error::ValueType(stringify!(#name)));
                    }
                    match case.as_str() {
                        #(#decodes),*,
                        _ => Err(::composition_compat::Error::ValueType(stringify!(#name)))
                    }
                },
            )
        }
        Data::Union(_) => return Err(syn::Error::new_spanned(name, "union 不能自动导出")),
    };
    Ok(
        quote! {impl #impl_g ::composition_compat::ComponentValue for #name #type_g #where_c{
            fn shape(
                types: &mut ::std::collections::BTreeMap<String, ::composition_compat::Shape>
            ) -> ::composition_compat::Shape {
                let name = #type_name;
                if !types.contains_key(&name) {
                    types.insert(name.clone(), ::composition_compat::Shape::Null);
                    let shape = #shape;
                    types.insert(name.clone(), shape);
                }
                ::composition_compat::Shape::Ref(name)
            }
            fn into_value(self)->::composition_compat::Result<::composition_compat::Value>{#encode}
            fn from_value(value: ::composition_compat::Value)->::composition_compat::Result<Self>{#decode}
        }},
    )
}
fn record_shape(keys: &[String], types: &[&Type]) -> proc_macro2::TokenStream {
    quote! {
        ::composition_compat::Shape::Record(::std::collections::BTreeMap::from([
            #((#keys.into(), <#types as ::composition_compat::ComponentValue>::shape(types))),*
        ]))
    }
}

fn fields(fields: &Fields) -> (Vec<syn::Ident>, Vec<&Type>) {
    fields
        .iter()
        .enumerate()
        .map(|(i, f)| {
            (
                f.ident.clone().unwrap_or_else(|| format_ident!("_{i}")),
                &f.ty,
            )
        })
        .unzip()
}
fn construct(
    prefix: proc_macro2::TokenStream,
    fields: &Fields,
    names: &[syn::Ident],
    bindings: &[syn::Ident],
) -> proc_macro2::TokenStream {
    match fields {
        Fields::Named(_) => quote!(#prefix{#(#names:#bindings),*}),
        Fields::Unnamed(_) => quote!(#prefix(#(#bindings),*)),
        Fields::Unit => prefix,
    }
}

#[proc_macro_attribute]
pub fn component_interface(args: TokenStream, input: TokenStream) -> TokenStream {
    interface(args.into(), parse_macro_input!(input as ItemImpl))
        .unwrap_or_else(|e| e.into_compile_error())
        .into()
}
fn result_type(ty: &Type) -> syn::Result<(&Type, bool)> {
    let Type::Path(path) = ty else {
        return Err(syn::Error::new_spanned(ty, "方法必须返回 Result<T>"));
    };
    let segment = path.path.segments.last().unwrap();
    if segment.ident != "Result" {
        return Err(syn::Error::new_spanned(ty, "方法必须返回 Result<T>"));
    }
    let PathArguments::AngleBracketed(args) = &segment.arguments else {
        return Err(syn::Error::new_spanned(ty, "缺少结果类型"));
    };
    let Some(GenericArgument::Type(inner)) = args.args.first() else {
        return Err(syn::Error::new_spanned(ty, "缺少结果类型"));
    };
    if let Type::Path(p) = inner {
        let last = p.path.segments.last().unwrap();
        if last.ident == "TypedEffect"
            && let PathArguments::AngleBracketed(a) = &last.arguments
            && let Some(GenericArgument::Type(t)) = a.args.first()
        {
            return Ok((t, true));
        }
    }
    Ok((inner, false))
}
fn interface(
    args: proc_macro2::TokenStream,
    mut item: ItemImpl,
) -> syn::Result<proc_macro2::TokenStream> {
    let mut namespace = None;
    let mut name = None;
    let mut version = None;
    let parser = syn::meta::parser(|meta| {
        if meta.path.is_ident("namespace") {
            namespace = Some(meta.value()?.parse::<syn::LitStr>()?);
        } else if meta.path.is_ident("name") {
            name = Some(meta.value()?.parse::<syn::LitStr>()?);
        } else if meta.path.is_ident("version") {
            version = Some(meta.value()?.parse::<syn::LitInt>()?);
        } else {
            return Err(meta.error("未知接口选项"));
        }
        Ok(())
    });
    syn::parse::Parser::parse2(parser, args)?;
    let error = || syn::Error::new_spanned(&item.self_ty, "需要 namespace、name、version");
    let namespace = namespace.ok_or_else(error)?;
    let name = name.ok_or_else(error)?;
    let version = version.ok_or_else(error)?;
    if version.base10_parse::<u32>()? == 0 {
        return Err(syn::Error::new_spanned(&version, "接口版本必须大于0"));
    }
    if item.trait_.is_some() || !item.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(&item, "请导出具体类型的固有 impl"));
    }
    let ty = &item.self_ty;
    let mut descriptions = vec![];
    let mut arms = vec![];
    let mut portable_arms = vec![];
    let mut portable_descriptions = vec![];
    let mut clients = vec![];
    let Type::Path(path) = ty.as_ref() else {
        return Err(syn::Error::new_spanned(ty, "需要命名对象类型"));
    };
    let client = format_ident!("{}Client", path.path.segments.last().unwrap().ident);
    let mut labels = std::collections::BTreeSet::new();
    for member in &mut item.items {
        let syn::ImplItem::Fn(method) = member else {
            continue;
        };
        if !matches!(method.vis, syn::Visibility::Public(_)) {
            continue;
        }
        let mut wire_name = None;
        let mut attributes = Vec::new();
        for attribute in std::mem::take(&mut method.attrs) {
            if attribute.path().is_ident("component_method") {
                attribute.parse_nested_meta(|meta| {
                    if !meta.path.is_ident("name") || wire_name.is_some() {
                        return Err(meta.error("仅允许一个wire方法name"));
                    }
                    wire_name = Some(meta.value()?.parse::<syn::LitStr>()?);
                    Ok(())
                })?;
            } else {
                attributes.push(attribute);
            }
        }
        method.attrs = attributes;
        let signature = &method.sig;
        let m = &signature.ident;
        if matches!(m.to_string().as_str(), "new" | "new_at" | "in_context") {
            return Err(syn::Error::new_spanned(
                signature,
                "方法名与生成客户端保留方法冲突",
            ));
        }
        let label = wire_name
            .map(|name| name.value())
            .unwrap_or_else(|| m.to_string());
        if label.is_empty()
            || label.len() > 128
            || !label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        {
            return Err(syn::Error::new_spanned(signature, "wire方法名无效"));
        }
        if !labels.insert(label.clone()) {
            return Err(syn::Error::new_spanned(signature, "wire方法名重复"));
        }
        if !signature.generics.params.is_empty() {
            return Err(syn::Error::new_spanned(
                signature,
                "导出方法不能带未实例化泛型",
            ));
        }
        let Some(FnArg::Receiver(receiver)) = signature.inputs.first() else {
            return Err(syn::Error::new_spanned(signature, "导出方法需要 &self"));
        };
        if receiver.reference.is_none() || receiver.mutability.is_some() {
            return Err(syn::Error::new_spanned(
                receiver,
                "异步对象请使用 &self 和内部可变性",
            ));
        }
        let mut types = vec![];
        let mut bindings = vec![];
        let mut call_args = vec![];
        let mut contextual = false;
        for (index, arg) in signature.inputs.iter().skip(1).enumerate() {
            let FnArg::Typed(arg) = arg else {
                unreachable!()
            };
            if matches!(arg.ty.as_ref(),Type::Path(p) if p.path.segments.last().is_some_and(|s|s.ident=="GuestContext"))
            {
                call_args.push(quote!(_context.clone()));
                contextual = true;
                continue;
            }
            types.push(&arg.ty);
            let binding = format_ident!("argument_{index}");
            call_args.push(quote!(#binding));
            bindings.push(binding);
        }
        let ReturnType::Type(_, ret) = &signature.output else {
            return Err(syn::Error::new_spanned(signature, "需要显式 Result<T>"));
        };
        let (output, effect) = result_type(ret)?;
        let await_call = signature.asyncness.map(|_| quote!(.await));
        descriptions.push(quote! {
            (#label.into(), ::composition_compat::Method {
                arguments: vec![#(<#types as ::composition_compat::ComponentValue>::shape(&mut types)),*],
                output: <#output as ::composition_compat::ComponentValue>::shape(&mut types)
            })
        });
        let convert = if effect {
            quote!(Ok(result.erase()))
        } else {
            quote!(Ok(::composition_compat::Effect::read(
                ::composition_compat::ComponentValue::into_value(result)?
            )))
        };
        let decode_arguments = quote! {
            let mut arguments = arguments.into_iter();
            #(
                let #bindings = <#types as ::composition_compat::ComponentValue>::from_value(
                    arguments.next().ok_or(::composition_compat::Error::ValueType("argument"))?
                )?;
            )*
        };
        let arm = quote! {
            #label => {
                #decode_arguments
                let result = instance.#m(#(#call_args),*)#await_call?;
                #convert
            }
        };
        if !contextual && !effect {
            portable_descriptions.push(descriptions.last().unwrap().clone());
            portable_arms.push(quote! {
                #label => {
                    #decode_arguments
                    let result = instance.#m(#(#call_args),*)#await_call?;
                    ::composition_compat::ComponentValue::into_value(result)
                }
            });
        }
        arms.push(arm);
        clients.push(quote! {
            pub async fn #m(&self, #(#bindings: #types),*) -> ::composition_compat::Result<#output> {
                let output = self.object.invoke(
                    &self.context,
                    #label,
                    vec![#(::composition_compat::ComponentValue::into_value(#bindings)?),*]
                ).await?;
                <#output as ::composition_compat::ComponentValue>::from_value(output)
            }
        });
    }
    Ok(
        quote! {#item impl ::composition_compat::ExportObject for #ty{
            fn interface_id() -> ::composition_compat::InterfaceId {
                ::composition_compat::InterfaceId {
                    namespace: #namespace.into(), name: #name.into(), major: #version
                }
            }
            fn portable_contract() -> ::composition_compat::Contract {
                let mut types = ::std::collections::BTreeMap::new();
                let methods = ::std::collections::BTreeMap::from([#(#portable_descriptions),*]);
                ::composition_compat::Contract {
                    interface: ::composition_compat::InterfaceId {
                        namespace: #namespace.into(), name: #name.into(), major: #version
                    },
                    types,
                    methods
                }
            }
            fn dispatch_portable(
                &self, method: String, arguments: Vec<::composition_compat::Value>
            ) -> ::std::pin::Pin<Box<dyn ::std::future::Future<
                Output = ::composition_compat::Result<::composition_compat::Value>
            > + '_>> {
                let _instance = self;
                let _arguments = &arguments;
                Box::pin(async move {
                    let instance = _instance;
                    let _ = &instance;
                    match method.as_str() {
                        #(#portable_arms,)*
                        _ => Err(::composition_compat::Error::UnknownMethod(method))
                    }
                })
            }
            fn dispatch(
                &self,
                _context: ::composition_compat::GuestContext,
                method: String,
                arguments: Vec<::composition_compat::Value>
            ) -> ::std::pin::Pin<Box<dyn ::std::future::Future<
                Output = ::composition_compat::Result<::composition_compat::Effect>
            > + '_>> {
                let instance = self;
                Box::pin(async move {
                    match method.as_str() {
                        #(#arms),*,
                        _ => Err(::composition_compat::Error::UnknownMethod(method))
                    }
                })
            }
            fn contract() -> ::composition_compat::Contract {
                let mut types = ::std::collections::BTreeMap::new();
                let methods = ::std::collections::BTreeMap::from([#(#descriptions),*]);
                ::composition_compat::Contract {
                    interface: ::composition_compat::InterfaceId {
                        namespace: #namespace.into(), name: #name.into(), major: #version
                    },
                    types,
                    methods
                }
            }
            fn export(
                self: ::std::rc::Rc<Self>,
                executor: &::composition_compat::LocalExecutor,
                owner: ::composition_compat::GuestContext
            ) -> ::composition_compat::Result<::composition_compat::Object> {
                ::composition_compat::Object::export(
                    executor, owner, Self::contract(), move |context, method, arguments| {
                        let instance = self.clone();
                        Box::pin(async move {
                            ::composition_compat::ExportObject::dispatch(
                                instance.as_ref(), context, method, arguments
                            ).await
                        })
                    }
                )
            }
        }
        #[derive(Clone)]
        pub struct #client {
            object: ::composition_compat::Object,
            context: ::composition_compat::GuestContext,
        }
        impl #client {
            /// 复用已验证的对象身份，显式使用本次实际调用者的资源上下文
            pub fn in_context(&self, context: ::composition_compat::GuestContext) -> Self {
                Self { object: self.object.clone(), context }
            }
            pub fn new_at(
                object: ::composition_compat::Object,
                context: ::composition_compat::GuestContext,
                interface: ::composition_compat::InterfaceId
            ) -> ::composition_compat::Result<Self> {
                let expected = <#ty as ::composition_compat::ExportObject>::contract_at(interface);
                if object.fingerprint() != expected.fingerprint()? {
                    return Err(::composition_compat::Error::ContractMismatch(
                        "typed client identity".into()
                    ));
                }
                Ok(Self { object, context })
            }
            pub fn new(
                object: ::composition_compat::Object,
                context: ::composition_compat::GuestContext
            ) -> ::composition_compat::Result<Self> {
                let expected = <#ty as ::composition_compat::ExportObject>::contract();
                if object.fingerprint() != expected.fingerprint()? {
                    return Err(::composition_compat::Error::ContractMismatch(
                        "typed client".into()
                    ));
                }
                Ok(Self { object, context })
            }
            #(#clients)*
        }
        impl ::composition_compat::ClientBinding for #client {
            fn contract_at(interface: ::composition_compat::InterfaceId) -> ::composition_compat::Contract {
                <#ty as ::composition_compat::ExportObject>::contract_at(interface)
            }
            fn interface_id() -> ::composition_compat::InterfaceId {
                <#ty as ::composition_compat::ExportObject>::interface_id()
            }
            fn bind(object: ::composition_compat::Object, context: ::composition_compat::GuestContext,
                interface: ::composition_compat::InterfaceId) -> ::composition_compat::Result<Self> {
                Self::new_at(object,context,interface)
            }
        }},
    )
}
