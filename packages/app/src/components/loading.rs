//! 加载前校验代码、接口与授予能力；每个模块只复用明确授予的服务槽
//!
//! prepare阶段建立候选与工厂，不直接替换当前服务。原生模块是可信代码；
//! 其他语言经开放Backend准备，授予目录始终由requires收紧，不能继承加载命令的私有能力
use super::*;
use composition_compat::{Definition, Effect, ExportObject, Value as Wire};

/// 候选代码声明与同次官方发现得到的冻结映像，重载默认重新打开。
#[derive(Default)]
pub(super) struct CodeSource<'a> {
    pub expected: Option<&'a str>,
    pub opened: Option<official::Opened>,
}
#[derive(Clone)]
/// 未发布候选；保留 authority Scope 与原生库，直到候选/在途对象租约释放
pub(super) struct Prepared {
    /// 配置注册代次随候选保留，失败或退役后旧 Reader 不能复活。
    pub _configuration_scope: Option<composition_host::Scope>,
    /// Backend 发布的选项 Schema，只用于后续实例准备。
    pub backend_options: Option<composition_config::Definition>,
    /// 代码发布的Adapter专属Schema，预检必须与实际describe完全一致。
    pub adapter_schemas: Option<configuration::discovery::AdapterSchemas>,
    /// 持有主体控制能力的根Scope，不能早于候选释放
    pub _authority_scope: Option<composition_host::Scope>,
    /// 完整Assembly候选图；单模块候选为None
    pub graph: Option<composition_host::portable_assembly::PreparedGraph>,
    /// 完整Rust模块装配；与语言子图共用候选发布和真实树就绪检查
    pub native_graph: Option<composition_host::PreparedAssembly>,
    /// 模块代码owner独立于准备调用，冻结工厂及旧代次对象固定此租约
    pub _module_scope: Option<composition_host::Scope>,
    /// 语言工厂预检入口；原生候选不需要
    pub probe: Option<composition_compat::Endpoint>,
    /// requires收紧且可能附加撤权检查的目录
    pub interfaces: composition_compat::Interfaces,
    /// 已校验的清单，提交与后续重载的依据
    pub config: ComponentConfig,
    /// 尚待挂载到候选realm的core组件
    pub component: composition_core::Component,
    /// 原生映像租约，动态对象可使其跨越发现替换继续存活
    pub library: Option<composition_native::NativeLibrary>,
}
/// 解析代码与契约并建立受限工厂，不切换当前发现或迁移状态
pub(super) async fn prepare(
    application: &Application,
    authority: &composition_host::graph::GraphAuthority,
    config: ComponentConfig,
    grant: Option<composition_compat::CapabilityGrant>,
    capabilities: Vec<(String, Object)>,
    migrations: &[migration::Migration],
    code: CodeSource<'_>,
) -> Result<Prepared> {
    let CodeSource {
        expected: expected_code,
        opened,
    } = code;
    official::validate(&config, grant.is_some())?;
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
        if config.backend == ComponentBackend::Native {
            let mut prepared = native_assembly::prepare(
                application,
                native_assembly::NativeSource {
                    config: config.clone(),
                    library: match opened {
                        Some(opened) => {
                            opened.into_library(&config, expected_code)?
                        }
                        None => {
                            native_library(&config.path, expected_code).await?
                        }
                    },
                },
                definition,
                inputs.clone(),
                grant,
                authority_scope,
                capabilities,
            )
            .await?;
            if let Some(mut assembly) = prepared.native_graph.take() {
                for migration in migrations {
                    assembly = migration.retain_inputs(assembly);
                }
                prepared.component = assembly
                    .component(
                        application.executor(),
                        prepared.interfaces.clone(),
                    )
                    .map_err(bridge)?;
                prepared.native_graph = Some(assembly);
            }
            return Ok(prepared);
        }
        let graph = application
            .prepare_assembly(*definition.clone(), inputs.clone())
            .await
            .map_err(bridge)?;
        // 描述注册归应用目录；受限副本只持有服务槽和主体撤销令牌
        graph
            .register_contracts(&application.interfaces())
            .map_err(bridge)?;
        let mut allowed = config.interfaces();
        allowed.extend(config.all_declared_dependencies());
        let interfaces = application
            .interfaces()
            .restricted(&allowed)
            .map_err(bridge)?;
        let interfaces = match &grant {
            Some(grant) => interfaces.guarded(grant.clone()).map_err(bridge)?,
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
        for (name, object) in &capabilities {
            interfaces
                .grant_capability(name.clone(), object.clone())
                .map_err(bridge)?;
        }
        let mut assembly = graph
            .assembly(application, interfaces.clone())
            .map_err(bridge)?;
        for migration in migrations {
            assembly = migration.retain_inputs(assembly);
        }
        let component = assembly
            .component(application.executor(), interfaces.clone())
            .map_err(bridge)?;
        return Ok(Prepared {
            _configuration_scope: None,
            backend_options: None,
            adapter_schemas: None,
            _authority_scope: authority_scope.map(|(scope, _, _)| scope),
            graph: Some(graph),
            native_graph: None,
            _module_scope: None,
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
        // SAFETY: 此入口仅接收宿主或用户显式加载的可信原生模块
        // 模块必须遵守稳定 C ABI、对象线程与回调生命周期契约；不是沙箱
        // library 随 Prepared 及其工厂保留，返回对象继续固定对应代码映像
        let library = native_library(&config.path, expected_code).await?;
        use composition_compat::portable::factory::ComponentModule;
        if library.contract().interface == ComponentModule::interface_id() {
            return Err(Error::Configuration(
                "ComponentModule/v1必须使用assembly目标及显式definition/inputs"
                    .into(),
            ));
        }
        if library.contract().interface.key() != name {
            return Err(Error::Configuration(
                "原生模块提供的接口身份与目标不一致".into(),
            ));
        }
        if let Some(expected) = &expected
            && expected.fingerprint().map_err(bridge)?
                != library.contract().fingerprint().map_err(bridge)?
        {
            return Err(Error::Configuration(
                "原生模块契约指纹不匹配，\
                请检查模块版本是否与当前宿主一致或重新构建该模块"
                    .into(),
            ));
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
                if argument
                    != &composition_compat::Shape::Object(descriptor.interface)
                {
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
    if let Some(expected) = expected_code
        && library.is_none()
    {
        use sha2::{Digest, Sha256};
        if !format!("{:x}", Sha256::digest(source.as_bytes()))
            .eq_ignore_ascii_case(expected)
        {
            return Err(Error::Configuration(
                "实际编译源码与配置声明摘要不一致".into(),
            ));
        }
    }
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
        inject: config
            .requires
            .iter()
            .cloned()
            .map(composition_compat::Requirement::required)
            .collect(),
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
                    options: composition_compat::Data::from_json(
                        config.backend_options.clone(),
                    )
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
    let probe = factory.clone();
    let probe_interfaces = interfaces.clone();
    let assembly_interfaces = interfaces.clone();
    let assembly_executor = executor.clone();
    let activation = ModuleActivation {
        host: application.clone(),
        is_backend: matches!(config.target, ComponentTarget::Backend { .. }),
        executor,
        global,
        interfaces,
        code: library.clone(),
        factory,
        entry: config.entry.clone(),
        requires: config.requires.clone(),
        expected,
        name,
    };
    let assembly = composition_host::PreparedAssembly::native(
        definition,
        &assembly_interfaces,
        move |context, _| {
            let activation = activation.clone();
            Box::pin(activation.activate(context))
        },
    )
    .map_err(bridge)?;
    let mut assembly = assembly;
    for migration in migrations {
        assembly = migration.retain_inputs(assembly);
    }
    let component = assembly
        .component(assembly_executor, assembly_interfaces)
        .map_err(bridge)?;
    Ok(Prepared {
        _configuration_scope: None,
        backend_options: None,
        adapter_schemas: None,
        _authority_scope: authority_scope.map(|(scope, _, _)| scope),
        graph: None,
        native_graph: None,
        _module_scope: None,
        probe,
        interfaces: probe_interfaces,
        config,
        component,
        library,
    })
}
/// 每次激活独立克隆的工厂输入；代码与授予目录固定在准备时的代次
#[derive(Clone)]
struct ModuleActivation {
    host: Application,
    is_backend: bool,
    executor: composition_compat::LocalExecutor,
    global: composition_compat::Interfaces,
    interfaces: composition_compat::Interfaces,
    code: Option<composition_native::NativeLibrary>,
    factory: Option<composition_compat::Endpoint>,
    entry: Option<String>,
    requires: Vec<String>,
    expected: Option<composition_compat::Contract>,
    name: String,
}

impl ModuleActivation {
    /// 在工厂原 caller 下执行、检查并发布对象；不持管理器 RefCell 借用
    async fn activate(
        self,
        context: GuestContext,
    ) -> composition_compat::Result<Effect> {
        let Self {
            host,
            is_backend,
            executor,
            global,
            interfaces,
            code,
            factory,
            entry,
            requires,
            expected,
            name,
        } = self;
        // Backend 的代码代次 Scope 独立于发现门面，使旧工厂能继续固定旧代码
        let generation = if is_backend {
            Some(
                host.scope_root("language.generation", requires.clone())
                    .await?,
            )
        } else {
            None
        };
        let execution = generation.as_ref().map_or_else(
            || context.clone(),
            |scope| scope.context().with_interfaces(interfaces.clone()),
        );
        let output = if let Some(code) = code {
            Wire::Object(code.object_async(&executor, execution.clone()).await?)
        } else {
            execution
                .invoke(factory.expect("语言工厂已准备"), Wire::Null)
                .await?
        };
        // Continue 仍是语言激活协议，不强制投影成已发布 Object
        if matches!(
            &output,
            Wire::Variant { type_name, case, .. }
                if type_name == "composition.activation" && case == "continue"
        ) {
            return Ok(Effect::read(output));
        }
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
                    return Err(composition_compat::Error::ContractMismatch(
                        name,
                    ));
                }
                if let Some(expected) = expected
                    && expected.fingerprint()? != descriptor.fingerprint()?
                {
                    return Err(composition_compat::Error::ContractMismatch(
                        name,
                    ));
                }
                // 先注册完整描述再发布；entry 只在对象已发布后按 requires 顺序调用
                global.declare_contract(descriptor.clone())?;
                interfaces.declare_contract(descriptor.clone())?;
                context.provide_object(&executor, object.clone()).await?;
                if let Some(entry) = entry {
                    let mut arguments = vec![];
                    for required in requires {
                        arguments.push(Wire::Object(
                            context.require_object(&required).await?,
                        ));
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
    }
}

/// 加载与配置声明匹配的独占可信原生映像。
async fn native_library(
    path: &Path,
    expected: Option<&str>,
) -> Result<composition_native::NativeLibrary> {
    // SAFETY: 仅接收可信原生组件；摘要核对发生在dlopen及入口调用之前。
    unsafe {
        composition_native::NativeLibrary::open_isolated(path, expected).await
    }
    .map_err(bridge)
}

/// 只读取常规UTF-8文件，额外读取一字节识别超限，不截断源码或清单。
pub(super) async fn read_text(
    path: &std::path::Path,
    limit: u64,
) -> Result<String> {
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
