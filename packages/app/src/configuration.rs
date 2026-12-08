//! 启动前发现、检查和导出配置声明；不创建业务任务或读取凭据环境变量。
mod application;
mod catalog;
pub use application::{
    ComponentBackend, ComponentConfig, ComponentTarget, Config,
    resolve_component_versions,
};
mod launch;
mod model_schema;
mod role_schema;
pub use launch::LaunchSettings;
/// 固定发布物发现，不执行组件代码。
pub mod discovery;
#[cfg(test)]
mod execution_tests;
#[cfg(test)]
mod network_audit_tests;
mod reference;
mod registration;
pub(crate) mod schema_reference;
use crate::sources::{self, ConfigSelection, UserDirectories};
pub use catalog::Catalog;
use composition_config::CompiledDefinition;
use magumu_run_controller::{Error, Result};
pub use registration::{grant, install};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

/// 内置完整集合来自所属组件声明，不从中央 Config 派生。
pub fn builtin_definition() -> Result<CompiledDefinition> {
    Catalog::builtin()?.compile()
}
fn configuration_error(error: composition_config::Error) -> Error {
    Error::Configuration(error.to_string())
}
struct Options {
    action: String,
    output: Option<PathBuf>,
    configuration: Option<PathBuf>,
    component: Option<String>,
}
impl Options {
    fn parse(mut arguments: impl Iterator<Item = String>) -> Result<Self> {
        let action = arguments.next().ok_or_else(usage)?;
        if !matches!(action.as_str(), "schema" | "docs" | "check") {
            return Err(usage());
        }
        let mut options = Self {
            action,
            output: None,
            configuration: None,
            component: None,
        };
        while let Some(argument) = arguments.next() {
            let value = arguments.next().ok_or_else(usage)?;
            match argument.as_str() {
                "--out"
                    if options.action != "check"
                        && options.output.is_none() =>
                {
                    options.output = Some(value.into());
                }
                "--config" if options.configuration.is_none() => {
                    options.configuration = Some(value.into());
                }
                "--component" if options.component.is_none() => {
                    options.component = Some(value);
                }
                _ => return Err(usage()),
            }
        }
        if options.action == "check" && options.configuration.is_none() {
            return Err(usage());
        }
        Ok(options)
    }
}
fn usage() -> Error {
    Error::InvalidArguments(
        concat!(
            "config schema [--config FILE] [--component ID] [--out FILE] | ",
            "config docs [--config FILE] [--component ID] [--out DIR] | ",
            "config check --config FILE"
        )
        .into(),
    )
}
/// 检查与导出只发现声明，不初始化组件、日志或维护任务。
pub fn command(mut arguments: impl Iterator<Item = String>) -> Result<()> {
    let first = arguments.next().ok_or_else(usage)?;
    if first == "models" {
        return crate::model_catalog::command(arguments);
    }
    let arguments = std::iter::once(first).chain(arguments);
    let options = Options::parse(arguments)?;
    let standalone =
        matches!(options.component.as_deref(), Some("keymap" | "startup"));
    if options.action == "check" && standalone {
        return check_standalone(&options);
    }
    let catalog = if let Some(path) = &options.configuration
        && !standalone
    {
        let snapshot = load(path)?;
        if options.action == "check" {
            let settings: magumu_i18n::Settings = serde_json::from_value(
                snapshot
                    .document
                    .get("localization")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!({})),
            )?;
            sources::localization::load(&snapshot, &settings)?;
        }
        discovery::catalog(&snapshot.document)?
    } else {
        Catalog::builtin()?
    };
    let definition = if let Some(component) = &options.component {
        catalog
            .definition(component)
            .ok_or_else(|| Error::Configuration("未发现该组件声明".into()))?
            .compile()
            .map_err(configuration_error)?
    } else {
        catalog.compile()?
    };
    match options.action.as_str() {
        "schema" => {
            let mut schema = definition.schema().clone();
            let object = schema.as_object_mut().expect("注册Schema为对象");
            object.entry("$id").or_insert_with(|| {
                serde_json::json!(format!(
                    "urn:magumu:configuration:{}:{}",
                    definition.id(),
                    definition.fingerprint()
                ))
            });
            object.insert(
                "$comment".into(),
                serde_json::json!(format!(
                    "definition={}; fingerprint={}",
                    definition.id(),
                    definition.fingerprint()
                )),
            );
            let text = serde_json::to_string_pretty(&schema)?;
            emit(options.output.as_deref(), &format!("{text}\n"))
        }
        "docs" => {
            let text = reference::render(definition.schema());
            let output = options
                .output
                .map(|directory| directory.join("configuration.md"));
            emit(output.as_deref(), &text)
        }
        "check" => {
            println!("配置校验通过");
            Ok(())
        }
        _ => unreachable!("action checked by parser"),
    }
}
/// 键位文件使用同一个 TUI 声明及具名编译检查，不启用桌面。
pub fn parse_keymap(text: &str) -> Result<magumu_tui::Bindings> {
    let parsed = composition_config::ParsedDocument::parse(text)
        .map_err(|error| Error::Configuration(error.to_string()))?;
    let mut value = parsed.value().clone();
    Catalog::builtin()?
        .definition("keymap")
        .expect("keymap declaration")
        .compile()
        .map_err(configuration_error)?
        .validate(&value)
        .map_err(|error| {
            Error::Configuration(
                parsed.error(&error.pointer, error.constraint).to_string(),
            )
        })?;
    if let Some(object) = value.as_object_mut() {
        object.remove("$schema");
    }
    magumu_tui::Bindings::from_document(value).map_err(|error| {
        Error::Configuration(parsed.error("", error.to_string()).to_string())
    })
}
fn check_standalone(options: &Options) -> Result<()> {
    let id = options.component.as_deref().ok_or_else(usage)?;
    let path = options.configuration.as_deref().ok_or_else(usage)?;
    let text = sources::files::read_explicit_configuration(path)?;
    if id == "keymap" {
        parse_keymap(&text).map_err(|error| {
            Error::Configuration(format!("{}: {error}", path.display()))
        })?;
        println!("配置校验通过");
        return Ok(());
    }
    let parsed =
        composition_config::ParsedDocument::parse(&text).map_err(|error| {
            Error::Configuration(format!("{}:{error}", path.display()))
        })?;
    Catalog::builtin()?
        .definition(id)
        .expect("standalone declaration")
        .compile()
        .map_err(configuration_error)?
        .validate(parsed.value())
        .map_err(|error| {
            Error::Configuration(format!(
                "{}:{}",
                path.display(),
                parsed.error(&error.pointer, error.constraint)
            ))
        })?;
    parsed
        .decode::<LaunchSettings>()
        .map_err(|_| {
            Error::Configuration(format!(
                "{}:{}",
                path.display(),
                parsed.error("", "invalid startup settings")
            ))
        })?
        .validate()?;
    println!("配置校验通过");
    Ok(())
}
fn load(path: &Path) -> Result<sources::ConfigSnapshot> {
    let selection = ConfigSelection {
        explicit: Some(path.into()),
        environment: None,
        directories: UserDirectories::discover()?,
        project: std::env::current_dir()?,
        project_trusted: false,
    };
    sources::load_config(&selection)
        .map_err(|error| Error::Configuration(error.to_string()))
}
fn emit(path: Option<&Path>, text: &str) -> Result<()> {
    let Some(path) = path else {
        std::io::stdout().lock().write_all(text.as_bytes())?;
        return Ok(());
    };
    let parent = path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(text.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(path)
        .map_err(|error| Error::Io(error.error.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn options_do_not_accept_duplicate_or_irrelevant_flags() {
        for arguments in [
            vec!["check"],
            vec!["check", "--component", "agent"],
            vec!["docs", "--out", "first", "--out", "second"],
        ] {
            let arguments = arguments.into_iter().map(str::to_owned);
            assert!(Options::parse(arguments).is_err());
        }
    }
    #[test]
    fn atomic_output_can_replace_an_existing_schema() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("schema.json");
        emit(Some(&path), "first").unwrap();
        emit(Some(&path), "second").unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "second");
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}
