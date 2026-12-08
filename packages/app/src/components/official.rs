//! 官方邻接模块仍走唯一 Manager、配置声明校验、准入与退役链。
use super::*;
use composition_compat::ExportObject;
use magumu::distribution::{Error as DistributionError, Installation};

#[cfg(test)]
#[path = "official_tests.rs"]
mod tests;

/// 只在官方发现与同次 Manager 候选间转移，不能跨重载缓存原路径代码。
pub(super) struct Opened {
    artifact: magumu::distribution::ModuleArtifact,
    library: composition_native::NativeLibrary,
}
impl Opened {
    pub(super) fn into_library(
        self,
        config: &ComponentConfig,
        expected: Option<&str>,
    ) -> Result<composition_native::NativeLibrary> {
        if self.artifact.path() != config.path
            || expected != Some(self.artifact.sha256())
        {
            return Err(Error::Configuration(
                "官方冻结映像与候选路径或摘要不符".into(),
            ));
        }
        Ok(self.library)
    }
}

fn installation() -> Result<Option<Installation>> {
    match Installation::current() {
        Ok(installation) => Ok(Some(installation)),
        Err(DistributionError::NotInstalled(_)) => Ok(None),
        Err(error) => Err(Error::Configuration(error.to_string())),
    }
}

/// 官方 VCS 的固定导出准入独立于 full_product；始终不授予图控制能力。
pub(super) fn validate(
    config: &ComponentConfig,
    full_product: bool,
) -> Result<()> {
    if full_product || config.validate().is_ok() {
        return config.validate_for_profile(full_product);
    }
    let ComponentTarget::Assembly {
        definition,
        inputs,
        ui: false,
    } = &config.target
    else {
        return config.validate();
    };
    let Some(installation) = installation()? else {
        return config.validate();
    };
    let artifact = installation
        .module("magumu_vcs_module")
        .map_err(|error| Error::Configuration(error.to_string()))?;
    if artifact.path() != config.path
        || config.backend != ComponentBackend::Native
        || !definition.requires.is_empty()
        || !definition.children.is_empty()
        || definition.provides.len() != 2
    {
        return config.validate();
    }
    let Wire::Record { type_name, fields } = inputs else {
        return config.validate();
    };
    if type_name != "vcs.process_provider.inputs/v1" || !fields.is_empty() {
        return config.validate();
    }
    for expected in [
        magumu_tools_provider::vcs::Directory::contract(),
        magumu_tools_provider::vcs::WritableDirectory::contract(),
    ] {
        check_export(definition, &expected)?;
    }
    // 只允许这对经过摘要绑定的导出。grant 仍为 None，故原准入链不会创建 ProductControl。
    config.validate_for_profile(true)
}

/// 绑定官方清单的摘要；重载也执行相同检查，禁止只在首次发现时核对。
pub(super) fn expected_code(
    config: &ComponentConfig,
) -> Result<Option<String>> {
    if config.backend != ComponentBackend::Native {
        return Ok(None);
    }
    let Some(installation) = installation()? else {
        return Ok(None);
    };
    for name in installation.module_names() {
        let module = installation
            .module(name)
            .map_err(|error| Error::Configuration(error.to_string()))?;
        if module.path() == config.path {
            return Ok(Some(module.sha256().into()));
        }
    }
    Ok(None)
}

impl Manager {
    /// 并行准备独立官方 UI 工厂；提交仍由原 operations 锁逐项串行执行。
    pub async fn install_official_ui(
        &self,
        configured: &[ComponentConfig],
    ) -> Result<()> {
        let entries = [
            (
                "magumu_tool_presenter_module",
                "official-tool-presenter",
                "ui.tool_presenter.inputs/v1",
                magumu_tui::components::tool_presenters::ToolPresenter::contract(),
            ),
            (
                "magumu_syntax_module",
                "official-syntax",
                magumu_tool_presenter::syntax::INPUTS,
                magumu_tool_presenter::syntax::Syntax::contract(),
            ),
            (
                "magumu_theme_module",
                "official-themes",
                magumu_tui::components::theme_registry::INPUTS,
                magumu_tui::components::theme_registry::ThemeDefinitions::contract(),
            ),
        ];
        let tasks = entries
            .into_iter()
            .filter(|(_, _, _, contract)| {
                !configured.iter().any(|config| {
                    config.interfaces().contains(&contract.interface.key())
                })
            })
            .map(|(module, instance, inputs, contract)| {
                self.install_official_component(
                    module,
                    instance,
                    Wire::Record {
                        type_name: inputs.into(),
                        fields: Default::default(),
                    },
                    contract,
                    true,
                )
            });
        futures_util::future::try_join_all(tasks).await?;
        Ok(())
    }
    /// 从官方工厂冻结完整声明，再经原受管 Assembly 路径装配。
    ///
    /// 输入保留名义类型，准备阶段只读 Schema 和工厂描述；激活仍由 core 负责。
    pub async fn install_official_component(
        &self,
        module: &str,
        instance: &str,
        inputs: Wire,
        expected: composition_compat::Contract,
        ui: bool,
    ) -> Result<bool> {
        let started = std::time::Instant::now();
        let Some(installation) = installation()? else {
            return Ok(false);
        };
        if !installation.module_names().any(|name| name == module) {
            return Ok(false);
        }
        let artifact = installation
            .module(module)
            .map_err(|error| Error::Configuration(error.to_string()))?;
        // SAFETY: 仅接受可信可执行文件邻接清单，工厂准备保持业务未激活。
        let (definition, library) = unsafe {
            artifact
                .open_definition(&self.application, inputs.clone())
                .await
        }
        .map_err(|error| Error::Configuration(error.to_string()))?;
        tracing::debug!(
            event = "official_startup_stage",
            module,
            stage = "definition",
            elapsed_ms = started.elapsed().as_millis() as u64,
        );
        check_export(&definition, &expected)?;
        let target = ComponentTarget::Assembly {
            definition: Box::new(definition),
            inputs,
            ui,
        };
        let config = official_config(instance, artifact.path().into(), target);
        self.load_candidate(
            config,
            None,
            None,
            Some(Opened { artifact, library }),
        )
        .await?;
        tracing::debug!(
            event = "official_startup_stage",
            module,
            stage = "loaded",
            elapsed_ms = started.elapsed().as_millis() as u64,
        );
        Ok(true)
    }
}

fn check_export(
    definition: &composition_compat::assembly::AssemblyDefinition,
    expected: &composition_compat::Contract,
) -> Result<()> {
    let provided = definition
        .provides
        .iter()
        .find(|contract| contract.interface == expected.interface)
        .ok_or_else(|| {
            Error::Configuration(format!(
                "官方模块缺少固定导出：{}",
                expected.interface.key(),
            ))
        })?;
    if provided.fingerprint().map_err(bridge)?
        != expected.fingerprint().map_err(bridge)?
    {
        return Err(Error::Configuration(format!(
            "官方模块固定导出指纹不匹配：{}",
            expected.interface.key(),
        )));
    }
    Ok(())
}

fn official_config(
    name: &str,
    path: PathBuf,
    target: ComponentTarget,
) -> ComponentConfig {
    ComponentConfig {
        name: name.into(),
        backend: ComponentBackend::Native,
        backend_version: 1,
        backend_options: serde_json::json!({}),
        limits: Default::default(),
        path,
        target,
        requires: vec![],
        entry: None,
    }
}
