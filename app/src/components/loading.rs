//! 加载前校验代码、接口与授予能力；每个模块只复用明确授予的服务槽
//!
//! prepare阶段建立候选与工厂，不直接替换当前服务。原生模块是可信代码；
//! 其他语言经开放Backend准备，授予目录始终由requires收紧，不能继承加载命令的私有能力
use super::*;
use composition_compat::{Definition, Effect, Value as Wire};
#[derive(Clone)]
pub(super) struct Prepared {
    pub _authority_scope: Option<composition_host::Scope>,
    pub graph: Option<composition_host::portable_assembly::PreparedGraph>,
    pub probe: Option<composition_compat::Endpoint>,
    pub interfaces: composition_compat::Interfaces,
    pub config: ComponentConfig,
    pub component: composition_core::Component,
    pub library: Option<composition_native::NativeLibrary>,
}
pub(super) async fn prepare(
    application: &Application,
    authority: &composition_host::graph::GraphAuthority,
    config: ComponentConfig,
    grant: Option<composition_compat::CapabilityGrant>,
    capabilities: Vec<(String, Object)>,
) -> Result<Prepared> {
    config.validate_for_profile(grant.is_some())?;
    let authority_scope = if let Some(grant) = &grant {
        let scope = application
            .scope_root(format!("authority:{}", config.name), vec![])
            .await
            .map_err(bridge)?;
        let interfaces = scope
            .context()
            .interfaces()
            .guarded(grant.clone())
            .map_err(bridge)?;
        let owner = scope.context().with_interfaces(interfaces);
        let graph = authority
            .approve_graph_control(owner.clone())
            .map_err(bridge)?;
        let product = composition_host::product::ProductControl::approve(
            application.clone(),
            owner,
            grant.clone(),
        )
        .map_err(bridge)?;
        Some((scope, graph.control.object, product))
    } else {
        None
    };
    if let ComponentTarget::Assembly {
        definition, inputs, ..
    } = &config.target
    {
        let graph = application
            .prepare_assembly(*definition.clone(), inputs.clone())
            .await
            .map_err(bridge)?;
        // 描述注册归应用目录；受限副本只持有服务槽和主体撤销令牌
        graph
            .register_contracts(&application.interfaces())
            .map_err(bridge)?;
        let interfaces = match &grant {
            Some(grant) => application
                .interfaces()
                .guarded(grant.clone())
                .map_err(bridge)?,
            None => application.interfaces(),
        };
        if let Some((_, graph, product)) = &authority_scope {
            interfaces
                .grant_capability("graph".into(), graph.clone())
                .map_err(bridge)?;
            interfaces
                .grant_capability("product".into(), product.clone())
                .map_err(bridge)?;
        }
        for (name, object) in &capabilities {
            interfaces
                .grant_capability(name.clone(), object.clone())
                .map_err(bridge)?;
        }
        let component = graph
            .assembly(application, interfaces.clone())
            .and_then(|assembly| assembly.component(application.executor(), interfaces.clone()))
            .map_err(bridge)?;
        return Ok(Prepared {
            _authority_scope: authority_scope.map(|(scope, _, _)| scope),
            graph: Some(graph),
            probe: None,
            interfaces,
            config,
            component,
            library: None,
        });
    }
    let name = config.interface();
    let global = application.interfaces();
    let expected = config.contract();
    if let Some(descriptor) = &expected {
        global
            .declare_contract(descriptor.clone())
            .map_err(bridge)?;
    } else if global.service_key(&name).is_err() {
        global.declare(&name).map_err(bridge)?;
    }
    let library = if config.backend == ComponentBackend::Native {
        // 清单只由可信宿主或显式用户命令加载；原生代码不是操作系统沙箱
        let library = unsafe { composition_native::NativeLibrary::open_versioned(&config.path) }
            .map_err(bridge)?;
        if library.contract().interface.key() != name {
            return Err(Error::Configuration(
                "原生模块提供的接口身份与目标不一致".into(),
            ));
        }
        if let Some(expected) = &expected
            && expected.fingerprint().map_err(bridge)?
                != library.contract().fingerprint().map_err(bridge)?
        {
            return Err(Error::Configuration("原生模块契约指纹不匹配".into()));
        }
        global
            .declare_contract(library.contract().clone())
            .map_err(bridge)?;
        config.validate_entry(library.contract())?;
        if let Some(entry) = &config.entry {
            for (argument, required) in library.contract().methods[entry]
                .arguments
                .iter()
                .zip(&config.requires)
            {
                let descriptor = global.describe(required).map_err(bridge)?;
                if argument != &composition_compat::Shape::Object(descriptor.interface) {
                    return Err(Error::Configuration(
                        "原生入口能力参数与requires契约不符".into(),
                    ));
                }
            }
        }
        Some(library)
    } else {
        None
    };
    let source = if library.is_none() {
        read_text(&config.path, 2 * 1024 * 1024).await?
    } else {
        String::new()
    };
    let mut allowed = config.requires.clone();
    allowed.push(name.clone());
    let interfaces = global.restricted(&allowed).map_err(bridge)?;
    let interfaces = match grant {
        Some(grant) => interfaces.guarded(grant).map_err(bridge)?,
        None => interfaces,
    };
    if let Some((_, graph, product)) = &authority_scope {
        interfaces
            .grant_capability("graph".into(), graph.clone())
            .map_err(bridge)?;
        interfaces
            .grant_capability("product".into(), product.clone())
            .map_err(bridge)?;
    }
    for (name, object) in capabilities {
        interfaces.grant_capability(name, object).map_err(bridge)?;
    }
    let executor = application.executor();
    let definition = Definition {
        name: format!("module:{}", config.name),
        backend: config.backend.as_str().into(),
        source: source.clone(),
        inject: config.requires.clone(),
        provide: vec![name.clone()],
    };
    let factory = if library.is_none() {
        let mut limits = config.limits.clone();
        limits.no_stdout = true;
        let compiled = application
            .prepare_language(
                config.backend.as_str(),
                config.backend_version,
                composition_compat::language::Prepare {
                    name: definition.name.clone(),
                    source,
                    options: composition_compat::Data::from_json(config.backend_options.clone())
                        .map_err(bridge)?,
                    limits,
                },
            )
            .await
            .map_err(bridge)?;
        Some(
            compiled
                .endpoint(application, interfaces.clone())
                .map_err(bridge)?,
        )
    } else {
        None
    };
    let code = library.clone();
    let is_backend = matches!(config.target, ComponentTarget::Backend { .. });
    let host = application.clone();
    let probe = factory.clone();
    let probe_interfaces = interfaces.clone();
    let entry = config.entry.clone();
    let requires = config.requires.clone();
    let assembly_interfaces = interfaces.clone();
    let assembly_executor = executor.clone();
    let expected = expected.clone();
    let assembly = composition_host::PreparedAssembly::native(definition,&assembly_interfaces, move |context, _| {
            let host=host.clone();
            let (executor, global, interfaces, code, factory, entry, requires, expected, name) = (
                executor.clone(),
                global.clone(),
                interfaces.clone(),
                code.clone(),
                factory.clone(),
                entry.clone(),
                requires.clone(),
                expected.clone(),
                name.clone(),
            );
            Box::pin(async move {
                let generation=if is_backend{Some(host.scope_root("language.generation",requires.clone()).await?)}else{None};
                let execution = generation.as_ref().map_or_else(
                    || context.clone(),
                    |scope| scope.context().with_interfaces(interfaces.clone()),
                );
                let output = if let Some(code) = code {
                    Wire::Object(code.object(&executor, execution.clone())?)
                } else {
                    execution
                        .invoke(factory.expect("语言工厂已准备"), Wire::Null)
                        .await?
                };
                if matches!(&output,Wire::Variant{type_name,case,..}if type_name=="composition.activation"&&case=="continue"){return Ok(Effect::read(output));}
                match output {
                    Wire::Object(object) => {
                        let object = if let Some(scope) = generation {
                            composition_host::language::discovery(
                                &executor,
                                context.clone(),
                                composition_host::language::retain(
                                    scope,
                                    executor.clone(),
                                    object,
                                )?,
                            )?
                        } else {
                            object
                        };
                        let descriptor = object.contract();
                        if descriptor.interface.key() != name {
                            return Err(composition_compat::Error::ContractMismatch(name));
                        }
                        if let Some(expected) = expected
                            && expected.fingerprint()? != descriptor.fingerprint()?
                        {
                            return Err(composition_compat::Error::ContractMismatch(name));
                        }
                        global.declare_contract(descriptor.clone())?;
                        interfaces.declare_contract(descriptor.clone())?;
                        context.provide_object(&executor, object.clone()).await?;
                        if let Some(entry) = entry {
                            let mut arguments = vec![];
                            for required in requires {
                                arguments
                                    .push(Wire::Object(context.require_object(&required).await?));
                            }
                            object.invoke(&context, &entry, arguments).await?;
                        }
                    }
                    Wire::Null => {
                        if expected.is_none() {
                            return Err(composition_compat::Error::InvalidDefinition(
                                "没有固定契约的Lua组件需返回自描述Object".into(),
                            ));
                        }
                    }
                    _ => {
                        return Err(composition_compat::Error::InvalidDefinition(
                            "组件激活需返回Object或已发布服务".into(),
                        ));
                    }
                }
                Ok(Effect::read(Wire::Null))
            })
        }).map_err(bridge)?;
    let component = assembly
        .component(assembly_executor, assembly_interfaces)
        .map_err(bridge)?;
    Ok(Prepared {
        _authority_scope: authority_scope.map(|(scope, _, _)| scope),
        graph: None,
        probe,
        interfaces: probe_interfaces,
        config,
        component,
        library,
    })
}
pub(super) async fn read_text(path: &std::path::Path, limit: u64) -> Result<String> {
    use tokio::io::AsyncReadExt;
    if !tokio::fs::metadata(path).await?.is_file() {
        return Err(Error::Configuration("组件/清单必须为常规文件".into()));
    }
    let mut file = tokio::fs::File::open(path).await?.take(limit + 1);
    let mut text = String::new();
    file.read_to_string(&mut text).await?;
    if text.len() as u64 > limit {
        return Err(Error::Configuration("组件/清单超过大小限制".into()));
    }
    Ok(text)
}
