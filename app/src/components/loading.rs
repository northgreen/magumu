//! 加载前校验代码、接口与授予能力；每个模块只复用明确授予的服务槽
use super::*;
use composition_compat::{Backend, Definition, Effect, Loader, Value as Wire};
#[derive(Clone)]
pub(super) struct Prepared {
    pub probe: Option<composition_compat::Endpoint>,
    pub interfaces: composition_compat::Interfaces,
    pub config: ComponentConfig,
    pub component: composition_core::Component,
    pub library: Option<composition_native::NativeLibrary>,
}
pub(super) async fn prepare(
    application: &Application,
    config: ComponentConfig,
) -> Result<Prepared> {
    config.validate()?;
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
    let source = if config.backend == ComponentBackend::Lua {
        let source = read_text(&config.path, 2 * 1024 * 1024).await?;
        mlua::Lua::new()
            .load(&source)
            .into_function()
            .map_err(|error| Error::Configuration(error.to_string()))?;
        source
    } else {
        String::new()
    };
    let mut allowed = config.requires.clone();
    allowed.push(name.clone());
    let interfaces = global.restricted(&allowed).map_err(bridge)?;
    let executor = application.executor();
    let loader = Loader::new(executor.clone(), interfaces.clone());
    let definition = Definition {
        name: format!("module:{}", config.name),
        backend: if library.is_some() { "native" } else { "lua" }.into(),
        source,
        inject: config.requires.clone(),
        provide: vec![name.clone()],
    };
    let factory = if library.is_none() {
        Some(
            composition_lua::LuaJit
                .load(&executor, &definition)
                .map_err(bridge)?,
        )
    } else {
        None
    };
    let code = library.clone();
    let probe = factory.clone();
    let probe_interfaces = interfaces.clone();
    let entry = config.entry.clone();
    let requires = config.requires.clone();
    let expected = expected.clone();
    let component = loader
        .native(definition, move |context, _| {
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
                let output = if let Some(code) = code {
                    Wire::Object(code.object(&executor, context.clone())?)
                } else {
                    context
                        .invoke(factory.expect("Lua工厂已编译"), Wire::Null)
                        .await?
                };
                match output {
                    Wire::Object(object) => {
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
        })
        .map_err(bridge)?;
    Ok(Prepared {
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
