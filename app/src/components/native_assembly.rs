//! native完整组件只改变部署入口，清单、权限和候选提交仍由Manager负责。
use super::*;
use composition_compat::{CapabilityGrant, ExportObject, Interfaces};
use composition_compat::{
    assembly::AssemblyDefinition, portable::factory::ComponentModule,
};
use composition_host::{PreparedAssembly, Scope};
use composition_native::NativeLibrary;

type Authority = Option<(Scope, Object, Object)>;

/// 已核对声明摘要的不可变映像，以及未改变的用户清单。
pub(super) struct NativeSource {
    pub config: ComponentConfig,
    pub library: NativeLibrary,
}

/// 代码Scope不发布业务接口；create/describe/prepare只能建立冻结工厂。
pub(super) async fn prepare(
    app: &Application,
    source: NativeSource,
    definition: &AssemblyDefinition,
    inputs: Wire,
    grant: Option<CapabilityGrant>,
    authority: Authority,
    capabilities: Vec<(String, Object)>,
) -> Result<Prepared> {
    let NativeSource { config, library } = source;
    let expected = ComponentModule::contract();
    if library.contract().fingerprint().map_err(bridge)?
        != expected.fingerprint().map_err(bridge)?
    {
        return Err(Error::Configuration(
            "native assembly需要ComponentModule/v1工厂".into(),
        ));
    }
    let module_scope = app
        .scope_root(format!("module.code:{}", config.name), vec![])
        .await
        .map_err(bridge)?;
    let factory =
        prepare_factory(app, &library, &module_scope, definition, inputs);
    let prepared = factory.await?.retain(module_scope.clone());
    prepared
        .register_contracts(&app.interfaces())
        .map_err(bridge)?;
    let interfaces = directory(app, &config, grant, &authority, capabilities)?;
    let component = prepared
        .component(app.executor(), interfaces.clone())
        .map_err(bridge)?;
    Ok(Prepared {
        _configuration_scope: None,
        backend_options: None,
        adapter_schemas: None,
        _authority_scope: authority.map(|(scope, _, _)| scope),
        _module_scope: Some(module_scope),
        graph: None,
        native_graph: Some(prepared),
        probe: None,
        interfaces,
        config,
        component,
        library: Some(library),
    })
}

async fn prepare_factory(
    app: &Application,
    library: &NativeLibrary,
    owner: &Scope,
    definition: &AssemblyDefinition,
    inputs: Wire,
) -> Result<PreparedAssembly> {
    let object = library
        .object_async(&app.executor(), owner.context())
        .await
        .map_err(bridge)?;
    let caller = app
        .scope_root("module.prepare", vec![])
        .await
        .map_err(bridge)?;
    let expected = Some(definition);
    let prepared = app
        .prepare_component_module_checked(
            object,
            caller.context(),
            inputs,
            expected,
        )
        .await;
    caller.close().await.map_err(bridge)?;
    prepared.map_err(bridge)
}

fn directory(
    app: &Application,
    config: &ComponentConfig,
    grant: Option<CapabilityGrant>,
    authority: &Authority,
    capabilities: Vec<(String, Object)>,
) -> Result<Interfaces> {
    let mut names = config.interfaces();
    names.extend(load_dependencies(config));
    let interfaces = app.interfaces().restricted(&names).map_err(bridge)?;
    let interfaces = match grant {
        Some(grant) => interfaces.guarded(grant).map_err(bridge)?,
        None => interfaces,
    };
    if let Some((_, graph, product)) = authority {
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
    Ok(interfaces)
}

/// ComponentModule 是代码工厂；语言 Backend 走独立目标，rust-component 服务不在此虚构。
pub(super) fn load_dependencies(config: &ComponentConfig) -> Vec<String> {
    if config.backend != ComponentBackend::Native {
        return config.load_dependencies();
    }
    let ComponentTarget::Assembly { definition, .. } = &config.target else {
        return config.load_dependencies();
    };
    let mut names = std::collections::BTreeSet::new();
    collect_dependencies(definition, &mut names);
    for provided in config.interfaces() {
        names.remove(&provided);
    }
    names.into_iter().collect()
}

fn collect_dependencies(
    definition: &AssemblyDefinition,
    names: &mut std::collections::BTreeSet<String>,
) {
    names.extend(definition.requires.iter().map(|c| c.interface.key()));
    for child in &definition.children {
        collect_dependencies(&child.definition, names);
    }
}
