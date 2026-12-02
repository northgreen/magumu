//! 固定的离线发布物协议：<代码路径>.config.json，不加载或执行候选代码。
use super::{Catalog, configuration_error};
use composition_config::Definition;
use magumu_agent::{ComponentConfig, ComponentTarget, Config, Error, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    path::{Path, PathBuf},
};

/// 发布物跟随 Rust/Lua/FFI 代码部署；实例配置不重复填写 Schema。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Publication {
    version: u32,
    backend: String,
    interface: String,
    source_sha256: String,
    schema: Value,
    #[serde(default)]
    backend_options_schema: Option<Value>,
    #[serde(default)]
    adapter_options_schema: Option<Value>,
    #[serde(default)]
    model_parameters_schema: Option<Value>,
}

/// 已核对代码身份、说明、Schema 和实例设置的候选声明。
#[derive(Clone)]
pub struct Candidate {
    /// 组件自己的声明，不含实例设置。
    pub definition: Definition,
    /// 本实例的限域纯数据配置。
    pub settings: Value,
    /// 原代码摘要；发布前再次核对，避免错误代码复用声明。
    pub source_sha256: String,
    /// 仅 Backend 发布的解释器选项声明，与实例 settings 分开。
    pub backend_options: Option<Definition>,
    /// Adapter发布的连接选项与模型参数；与组件本身的settings分开。
    pub adapter: Option<AdapterSchemas>,
}
/// 与API type及接口major绑定的标准配置声明，不含连接或模型实例值。
#[derive(Clone)]
pub struct AdapterSchemas {
    /// Provider选择的API type。
    pub api: String,
    /// 对应Adapter接口major。
    pub version: u32,
    /// 连接选项及其字段文档。
    pub options: Value,
    /// 模型参数及其字段文档。
    pub parameters: Value,
}
impl Candidate {
    /// 校验冻结声明对应的代码字节，不使用文件名猜测代码身份。
    pub fn check_code(&self, bytes: &[u8]) -> Result<()> {
        if digest(bytes) != self.source_sha256 {
            return Err(invalid("候选代码摘要与配置声明不一致"));
        }
        Ok(())
    }
}

/// 发布物路径是代码完整文件名后追加 .config.json，不替换扩展名。
pub fn publication_path(code: &Path) -> PathBuf {
    let mut name = code.as_os_str().to_os_string();
    name.push(".config.json");
    name.into()
}

/// 发现不调用 initialize、Backend、模型或后台任务；原生加载仍属可信代码边界。
pub fn discover(
    config: &ComponentConfig,
    settings: Option<&Value>,
) -> Result<Option<Candidate>> {
    let path = publication_path(&config.path);
    let text = match read_document(&path) {
        Ok(bytes) => bytes,
        Err(Error::Io(_)) if !path.try_exists()? && settings.is_none() => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let text = std::str::from_utf8(&text)
        .map_err(|_| invalid("配置声明必须为 UTF-8"))?;
    let document = Config::parse_document(text)
        .map_err(|_| invalid("配置声明 JSON 或重复键无效"))?;
    let publication: Publication = serde_json::from_value(document)
        .map_err(|_| invalid("配置声明信封无效"))?;
    if publication.version != 1
        || publication.backend != config.backend.as_str()
        || publication.interface != config.interface()
    {
        return Err(invalid("配置声明与候选后端或接口不一致"));
    }
    let definition = Definition::new(
        format!("component.{}", config.name),
        publication.schema,
    )
    .map_err(configuration_error)?;
    let compiled = definition.compile().map_err(configuration_error)?;
    let settings = settings.cloned().unwrap_or_else(|| json!({}));
    compiled.validate(&settings).map_err(configuration_error)?;
    let backend_options =
        backend_definition(config, publication.backend_options_schema)?;
    let adapter = match (
        publication.adapter_options_schema,
        publication.model_parameters_schema,
    ) {
        (None, None) => None,
        (Some(options), Some(parameters)) => {
            let ComponentTarget::Adapter { api_type, version } = &config.target
            else {
                return Err(invalid("只有Adapter目标可发布API选项和模型参数"));
            };
            for (name, schema) in
                [("options", &options), ("parameters", &parameters)]
            {
                Definition::new(
                    format!("adapter.{api_type}.v{version}.{name}"),
                    schema.clone(),
                )
                .and_then(|definition| definition.compile())
                .map_err(configuration_error)?;
            }
            Some(AdapterSchemas {
                api: api_type.clone(),
                version: *version,
                options,
                parameters,
            })
        }
        _ => return Err(invalid("Adapter须同时发布连接选项和模型参数Schema")),
    };
    let candidate = Candidate {
        definition,
        settings,
        source_sha256: publication.source_sha256,
        backend_options,
        adapter,
    };
    candidate.check_code(&read(&config.path)?)?;
    Ok(Some(candidate))
}

/// 从正文发现完整集合；这里不解析全局业务 Config，也不执行任何工厂。
pub fn catalog(document: &Value) -> Result<Catalog> {
    let mut document = document.clone();
    magumu_agent::resolve_component_versions(&mut document)?;
    let document = &document;
    let mut catalog = Catalog::builtin()?;
    catalog.model_candidates(document)?;
    let mut components = Vec::new();
    let mut backends = std::collections::BTreeMap::new();
    for component in document
        .get("components")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let (config, settings) = component_envelope(component)?;
        if let Some(candidate) = discover(&config, settings.as_ref())? {
            catalog.component(
                &config.name,
                candidate
                    .definition
                    .schema
                    .into_json()
                    .expect("definition is JSON"),
            )?;
            if let Some(options) = candidate.backend_options {
                catalog.backend_options(&config, &options)?;
                backends.insert(options.id.clone(), options);
            }
            if let Some(adapter) = candidate.adapter {
                catalog.adapter(
                    &adapter.api,
                    adapter.version,
                    adapter.options,
                    adapter.parameters,
                )?;
            }
        }
        components.push(config);
    }
    for component in components {
        check_backend_options(
            &component,
            backends.get(&backend_id(
                component.backend.as_str(),
                component.backend_version,
            )),
        )?;
    }
    Ok(catalog)
}

fn backend_definition(
    config: &ComponentConfig,
    schema: Option<Value>,
) -> Result<Option<Definition>> {
    let Some(schema) = schema else {
        return Ok(None);
    };
    let magumu_agent::ComponentTarget::Backend { language, version } =
        &config.target
    else {
        return Err(invalid("只有 Backend 可以发布解释器选项声明"));
    };
    let definition = Definition::new(backend_id(language, *version), schema)
        .map_err(configuration_error)?;
    definition.compile().map_err(configuration_error)?;
    Ok(Some(definition))
}
/// 后端选项声明的稳定目录身份，不与脚本实例设置混用。
pub fn backend_id(language: &str, version: u32) -> String {
    format!("backend.{language}.{version}")
}
/// 在启动或候选准备前校验解释器选项；未声明的非空选项不开放。
pub fn check_backend_options(
    config: &ComponentConfig,
    definition: Option<&Definition>,
) -> Result<()> {
    if config.backend == magumu_agent::ComponentBackend::Native {
        return Ok(());
    }
    if let Some(definition) = definition {
        definition
            .compile()
            .map_err(configuration_error)?
            .validate(&config.backend_options)
            .map_err(configuration_error)?;
    } else if config.backend_options != json!({}) {
        return Err(invalid("非空 Backend 选项缺少代码发布的 Schema 声明"));
    }
    Ok(())
}

/// 只移除已批准的 settings 扩展点；所有其余未知清单字段仍由 serde 拒绝。
pub fn component_envelope(
    document: &Value,
) -> Result<(ComponentConfig, Option<Value>)> {
    let mut document = document.clone();
    let object = document
        .as_object_mut()
        .ok_or_else(|| invalid("组件清单必须为对象"))?;
    let settings = object.remove("settings");
    let config = serde_json::from_value(document)
        .map_err(|_| invalid("组件启动信封无效"))?;
    Ok((config, settings))
}

/// Config 仅作为既有启动便利 DTO，不再拥有第三方 settings 的字段权威。
pub fn startup_document(document: &Value) -> Value {
    let mut document = document.clone();
    if let Some(object) = document.as_object_mut() {
        object.remove("skills");
        object.remove("documents");
        object.remove("external_editor");
        object.remove("clipboard");
        object.remove("images");
        object.remove("terminal");
        object.remove("localization");
        object.remove("mcp");
    }
    if let Some(components) =
        document.get_mut("components").and_then(Value::as_array_mut)
    {
        for component in components {
            if let Some(object) = component.as_object_mut() {
                object.remove("settings");
            }
        }
    }
    document
}

pub(super) fn read_document(path: &Path) -> Result<Vec<u8>> {
    read_bounded(path, Config::SOURCE_LIMIT)
}
fn read(path: &Path) -> Result<Vec<u8>> {
    read_bounded(path, 128 * 1024 * 1024)
}
fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let metadata = std::fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(invalid("配置发布物和代码必须为常规文件"));
    }
    if metadata.len() > limit as u64 {
        return Err(invalid("配置发布物或代码超限"));
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // 路径即使在元数据检查后被换成FIFO，open也不能阻塞配置检查。
        options.custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC);
    }
    let file = options.open(path)?;
    let before = file.metadata()?;
    if !before.is_file() || before.len() > limit as u64 {
        return Err(invalid("配置发布物或代码不是有界常规文件"));
    }
    let mut bytes = Vec::new();
    (&file).take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(invalid("配置发布物或代码超限"));
    }
    let after = file.metadata()?;
    if before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
    {
        return Err(invalid("配置发布物或代码在读取期间改变"));
    }
    Ok(bytes)
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn invalid(message: &str) -> Error {
    Error::Configuration(message.into())
}

#[cfg(all(test, unix))]
mod file_tests {
    use super::*;
    use std::{
        ffi::CString,
        os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    };

    #[test]
    fn fifo_publication_is_rejected_without_waiting_for_a_writer() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("schema.fifo");
        let name = CString::new(path.as_os_str().as_bytes()).unwrap();
        // 路径只位于独占临时目录，命名管道用于复现open先于metadata的阻塞。
        // SAFETY: the NUL-terminated path is owned by this test and mkfifo
        // only reads it to create a test-local FIFO.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let source = path.clone();
        let (sender, receiver) = std::sync::mpsc::channel();
        let task = std::thread::spawn(move || {
            sender.send(read_bounded(&source, 4096)).unwrap();
        });
        let result = receiver.recv_timeout(std::time::Duration::from_secs(2));
        if result.is_err() {
            // 即使旧实现回归，也先解除阻塞再失败，不给测试进程遗留等待线程。
            let _writer = std::fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&path);
        }
        task.join().unwrap();
        assert!(result.expect("普通来源检查不应等待FIFO对端").is_err());
    }
}
