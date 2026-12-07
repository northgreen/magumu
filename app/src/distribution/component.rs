//! 官方 Component 工厂的单一宿主准备边界；只返回拥有型声明。
use super::probes::{read_documents, read_syntax, read_vcs};
use super::{Error, ModuleArtifact};
use composition_compat::{Value, assembly::AssemblyDefinition};
use composition_host::{Application, Scope};
use magumu_tui::components::theme_registry::{
    INPUTS, REGISTRY, ThemeDefinitions, ThemeRegistry, ThemeRegistryClient,
};

pub(super) async fn verify_artifact(
    artifact: &ModuleArtifact,
) -> Result<(), Error> {
    if matches!(
        artifact.name(),
        "magumu_theme_module"
            | "magumu_syntax_module"
            | "magumu_vcs_module"
            | "magumu_document_formats_module"
    ) {
        return verify_theme_factory(artifact).await;
    }
    // SAFETY: 只探测调用者明确选择的可信可执行文件邻接发布物。
    let library = unsafe { artifact.open().await }?;
    library.drain().await.map_err(Error::Abi)
}

fn component_inputs(name: &str) -> Value {
    let identity = match name {
        "magumu_syntax_module" => magumu_tool_presenter::syntax::INPUTS,
        "magumu_vcs_module" => "vcs.process_provider.inputs/v1",
        "magumu_document_formats_module" => "documents.formats.inputs/v1",
        _ => INPUTS,
    };
    Value::Record {
        type_name: identity.into(),
        fields: Default::default(),
    }
}
pub(super) fn probe_failure(module: &str, reason: impl ToString) -> Error {
    Error::ProbeFailure {
        module: module.into(),
        reason: reason.to_string(),
    }
}

async fn verify_theme_factory(artifact: &ModuleArtifact) -> Result<(), Error> {
    // 当前 CLI 进程的唯一宿主；模块只在这棵真实组件图内激活。
    let application = Application::new();
    let result: Result<(), Error> = async {
        application.start().await.map_err(Error::Abi)?;
        // SAFETY: 发布根来自当前可信宿主，准备与正式装配复用相同受管边界。
        let definition = unsafe {
            artifact
                .definition(&application, component_inputs(artifact.name()))
                .await
        }?;
        check_component_export(&definition, artifact.name())?;
        exercise_theme(artifact, &application, &definition).await
    }
    .await;
    let closed = application.shutdown().await.map_err(Error::Abi);
    result?;
    closed?;
    if application.executor().live_endpoints() != 0 {
        return Err(probe_failure(
            artifact.name(),
            "主题探测关闭后仍有存活端点",
        ));
    }
    Ok(())
}

fn check_component_export(
    definition: &AssemblyDefinition,
    module: &str,
) -> Result<(), Error> {
    use composition_compat::ExportObject;
    let expected_requires = if module == "magumu_theme_module" {
        vec![composition_compat::Requirement::required(
            ThemeRegistry::contract(),
        )]
    } else {
        vec![]
    };
    let fingerprints = |contracts: &[composition_compat::Requirement<
        composition_compat::Contract,
    >]| {
        contracts
            .iter()
            .map(|requirement| {
                Ok((requirement.presence, requirement.target.fingerprint()?))
            })
            .collect::<composition_compat::Result<Vec<_>>>()
    };
    if fingerprints(&definition.requires).map_err(Error::Abi)?
        != fingerprints(&expected_requires).map_err(Error::Abi)?
        || !definition.children.is_empty()
    {
        return Err(probe_failure(
            "magumu_theme_module",
            "官方工厂依赖或子组件与声明不符",
        ));
    }
    let expected = match module {
        "magumu_syntax_module" => {
            magumu_tool_presenter::syntax::Syntax::contract()
        }
        "magumu_vcs_module" => {
            magumu_tools_provider::vcs::Directory::contract()
        }
        "magumu_document_formats_module" => {
            magumu_document_reader::DocumentReader::contract()
        }
        _ => ThemeDefinitions::contract(),
    };
    let mismatch = || {
        Error::Abi(composition_compat::Error::ContractMismatch(
            expected.interface.key(),
        ))
    };
    let provided = definition
        .provides
        .iter()
        .find(|contract| contract.interface == expected.interface)
        .ok_or_else(mismatch)?;
    if provided.fingerprint().map_err(Error::Abi)?
        != expected.fingerprint().map_err(Error::Abi)?
    {
        return Err(mismatch());
    }
    Ok(())
}

async fn exercise_theme(
    artifact: &ModuleArtifact,
    application: &Application,
    definition: &AssemblyDefinition,
) -> Result<(), Error> {
    // SAFETY: 候选与元数据读取使用同一发布摘要，拒绝准备后替换代码。
    let library = unsafe { artifact.open().await }?;
    let owner = application
        .scope_root("official.theme.code", vec![])
        .await
        .map_err(Error::Abi)?;
    let result =
        mount_theme(application, &library, &owner, definition, artifact.name())
            .await;
    let closed = owner.close().await.map_err(Error::Abi);
    let drained = library.drain().await.map_err(Error::Abi);
    result?;
    closed?;
    drained
}

async fn mount_theme(
    application: &Application,
    library: &composition_native::NativeLibrary,
    owner: &Scope,
    definition: &AssemblyDefinition,
    name: &str,
) -> Result<(), Error> {
    let appearance = if name == "magumu_theme_module" {
        let (changes, _) = tokio::sync::watch::channel(0);
        Some(
            magumu_tui::components::appearance::install(
                application,
                &owner.context(),
                changes,
            )
            .await
            .map_err(Error::Abi)?,
        )
    } else {
        None
    };
    let object = library
        .object_async(&application.executor(), owner.context())
        .await
        .map_err(Error::Abi)?;
    let prepared = application
        .prepare_component_module_checked(
            object,
            owner.context(),
            component_inputs(name),
            Some(definition),
        )
        .await
        .map_err(Error::Abi)?
        .retain(owner.clone());
    let installed = application
        .install_prepared(prepared)
        .await
        .map_err(Error::Abi)?;
    let result = match name {
        "magumu_syntax_module" => read_syntax(application).await,
        "magumu_vcs_module" => read_vcs(application).await,
        "magumu_document_formats_module" => read_documents(application).await,
        _ => read_themes(application, name).await,
    };
    let retired = installed.retire().await.map_err(Error::Abi);
    result?;
    retired?;
    if let Some(appearance) = appearance
        && (appearance.list() != ["frappe"]
            || appearance.snapshot().settings.theme != "frappe")
    {
        return Err(probe_failure(name, "主题退役未清理注册或回退 frappe"));
    }
    Ok(())
}

async fn read_themes(
    application: &Application,
    module: &str,
) -> Result<(), Error> {
    use magumu_tui::components::appearance::{MANAGEMENT, ThemeManagerClient};
    let scope = application
        .scope_root(
            "official.theme.check",
            vec![REGISTRY.into(), MANAGEMENT.into()],
        )
        .await
        .map_err(Error::Abi)?;
    let result: Result<(), Error> = async {
        let object = scope.require(REGISTRY).await.map_err(Error::Abi)?;
        let registry = ThemeRegistryClient::new(object, scope.context())
            .map_err(Error::Abi)?;
        let object = scope.require(MANAGEMENT).await.map_err(Error::Abi)?;
        let manager = ThemeManagerClient::new(object, scope.context())
            .map_err(Error::Abi)?;
        let registered = registry.list().await.map_err(Error::Abi)?;
        for name in ["latte", "frappe", "macchiato", "mocha", "legacy"] {
            if !registered.iter().any(|entry| entry == name) {
                return Err(probe_failure(
                    module,
                    format!("主题未注册：{name}"),
                ));
            }
            let before = manager.snapshot().await.map_err(Error::Abi)?;
            let revision = manager
                .select(before.revision, name.into())
                .await
                .map_err(Error::Abi)?
                .map_err(|error| probe_failure(module, error))?;
            let selected = manager.snapshot().await.map_err(Error::Abi)?;
            if selected.revision != revision || selected.settings.theme != name
            {
                return Err(probe_failure(module, "主题激活回执与快照不符"));
            }
            selected
                .theme
                .compile(revision)
                .map_err(|error| probe_failure(module, error))?;
        }
        Ok(())
    }
    .await;
    let closed = scope.close().await.map_err(Error::Abi);
    result?;
    closed
}

impl ModuleArtifact {
    /// 在给定宿主内冻结模块输入与完整声明，准备阶段保持业务组件未激活。
    ///
    /// 与正式 Manager 共用原 ComponentModule 协议，输入始终按工厂 Schema 解析。
    ///
    /// # Safety
    /// 调用者须信任邻接发布物中的原生代码；摘要校验仅用于完整性绑定。
    pub async unsafe fn definition(
        &self,
        application: &Application,
        inputs: Value,
    ) -> Result<AssemblyDefinition, Error> {
        // SAFETY: 与本方法相同的官方代码信任边界。
        let (definition, _) =
            unsafe { self.open_definition(application, inputs).await }?;
        Ok(definition)
    }

    /// 从一次摘要绑定的不可变映像读取声明，并将代码租约交给 Manager。
    /// 后续候选仍须重新核对工厂声明、输入 Schema、指纹和实际子树。
    ///
    /// # Safety
    /// 调用者须信任本发布物的原生代码；不得以声明代替组件准入。
    pub async unsafe fn open_definition(
        &self,
        application: &Application,
        inputs: Value,
    ) -> Result<(AssemblyDefinition, composition_native::NativeLibrary), Error>
    {
        let started = std::time::Instant::now();
        // SAFETY: 原生代码的信任义务由本方法调用者承担。
        let library = unsafe { self.open().await }?;
        tracing::debug!(
            target: "magumu",
            event = "module_definition_stage",
            module = self.name(),
            stage = "open",
            elapsed_ms = started.elapsed().as_millis() as u64,
        );
        let scope = application
            .scope_root("official.module.describe", vec![])
            .await
            .map_err(Error::Abi)?;
        let result =
            describe_factory(application, &library, &scope, inputs).await;
        tracing::debug!(
            target: "magumu",
            event = "module_definition_stage",
            module = self.name(),
            stage = "describe",
            elapsed_ms = started.elapsed().as_millis() as u64,
        );
        let closed = scope.close().await.map_err(Error::Abi);
        let drained = library.drain().await.map_err(Error::Abi);
        let definition = result?;
        closed?;
        drained?;
        Ok((definition, library))
    }
}

async fn describe_factory(
    application: &Application,
    library: &composition_native::NativeLibrary,
    scope: &Scope,
    inputs: Value,
) -> Result<AssemblyDefinition, Error> {
    use composition_compat::portable::factory::{
        ComponentModuleClient, factory_client,
    };
    let object = library
        .object_async(&application.executor(), scope.context())
        .await
        .map_err(Error::Abi)?;
    let module = ComponentModuleClient::new(object, scope.context())
        .map_err(Error::Abi)?;
    module
        .describe()
        .await
        .map_err(Error::Abi)?
        .check_arguments("inputs", std::slice::from_ref(&inputs))
        .map_err(Error::Abi)?;
    let factory = module.prepare(inputs.clone()).await.map_err(Error::Abi)?;
    let factory = factory_client(factory.object, scope.context().into())
        .map_err(Error::Abi)?;
    let definition = factory.describe().await.map_err(Error::Abi)?;
    definition.validate(&inputs).map_err(Error::Abi)?;
    Ok(definition)
}
