//! 在原Application内装配的可选Reader；只向组件传已授权文本。
use super::{SourceError, SourceErrorKind, SourceResult};
use composition_compat::{ExportObject, Value};
use composition_host::{Application, Scope};
use magumu_document_reader::{
    Description, DocumentReader, DocumentReaderClient, Input, Kind, Output,
};
use std::{collections::BTreeSet, path::Path};

/// 已冻结目录和受限调用Scope，原Application负责最终关闭。
#[derive(Clone)]
pub struct Reader {
    client: DocumentReaderClient,
    _scope: Scope,
    description: Description,
    installed: Option<composition_host::InstalledComponent>,
    library: Option<composition_native::NativeLibrary>,
}
impl Reader {
    /// 源码运行无官方清单时只启用内置格式；其他发布错误显式返回。
    pub async fn install(
        application: &Application,
        settings: magumu_document_reader::Settings,
    ) -> magumu_run_controller::Result<Option<Self>> {
        if !settings.optional_formats {
            return Ok(None);
        }
        let installation = match crate::distribution::Installation::current() {
            Ok(value) => value,
            Err(crate::distribution::Error::NotInstalled(_)) => {
                return Ok(None);
            }
            Err(error) => return Err(configuration(error)),
        };
        if !installation
            .module_names()
            .any(|name| name == "magumu_document_formats_module")
        {
            return Ok(None);
        }
        let artifact = installation
            .module("magumu_document_formats_module")
            .map_err(configuration)?;
        Self::install_artifact(application, &artifact)
            .await
            .map(Some)
    }
    /// 装配调用方明确选择的可信发布物，复用生产冻结映像及完整工厂校验链。
    pub async fn install_artifact(
        application: &Application,
        artifact: &crate::distribution::ModuleArtifact,
    ) -> magumu_run_controller::Result<Self> {
        let inputs = Value::Record {
            type_name: "documents.formats.inputs/v1".into(),
            fields: Default::default(),
        };
        // SAFETY: 官方清单核对大小和摘要，只有已授权bytes进入无依赖组件。
        let (definition, library) = unsafe {
            artifact.open_definition(application, inputs.clone()).await
        }
        .map_err(configuration)?;
        if !definition.requires.is_empty()
            || !definition.children.is_empty()
            || definition.provides != vec![DocumentReader::contract()]
        {
            return Err(configuration("DocumentReader工厂声明无效"));
        }
        let owner = application
            .scope_root("documents.reader.code", vec![])
            .await
            .map_err(configuration)?;
        let object = library
            .object_async(&application.executor(), owner.context())
            .await
            .map_err(configuration)?;
        let prepared = application
            .prepare_component_module_checked(
                object,
                owner.context(),
                inputs,
                Some(&definition),
            )
            .await
            .map_err(configuration)?
            .retain(owner);
        let installed = application
            .install_prepared(prepared)
            .await
            .map_err(configuration)?;
        // 实例属于唯一Application，scope和代码租约随真实shutdown排空。
        let mut reader =
            Self::connect(application).await.map_err(configuration)?;
        reader.installed = Some(installed);
        reader.library = Some(library);
        Ok(reader)
    }
    /// 连接已经由core装配的同源、Lua或FFI Reader；不拥有第二套运行时。
    pub async fn connect(
        application: &Application,
    ) -> composition_compat::Result<Self> {
        let interface = DocumentReader::contract().interface.key();
        let scope = application
            .scope_root("documents.reader.call", vec![interface.clone()])
            .await?;
        let object = scope.require(&interface).await?;
        let client = DocumentReaderClient::new(object, scope.context())?;
        let description = client.describe().await?;
        let mut seen = BTreeSet::new();
        if description.implementation.is_empty()
            || description.implementation.len() > 128
            || description.extensions.is_empty()
            || description.extensions.len() > 32
            || description.extensions.iter().any(|extension| {
                extension.is_empty()
                    || extension.len() > 32
                    || !extension
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                    || super::formats::BUILTIN.contains(&extension.as_str())
                    || !seen.insert(extension.clone())
            })
        {
            return Err(composition_compat::Error::InvalidDefinition(
                "Reader目录无效或格式歧义".into(),
            ));
        }
        Ok(Self {
            client,
            _scope: scope,
            description,
            installed: None,
            library: None,
        })
    }
    /// 显式退役官方实例并排空原生请求；旧目录后续读取返回ReaderUnavailable。
    pub async fn retire(&self) -> composition_compat::Result<()> {
        self._scope.clone().close().await?;
        if let Some(installed) = &self.installed {
            installed.retire().await?;
        }
        if let Some(library) = &self.library {
            library.drain().await?;
        }
        Ok(())
    }
    /// 唯一格式发现目录，外置扩展名只由组件描述提供。
    pub(crate) fn extensions(&self) -> Vec<&str> {
        super::formats::BUILTIN
            .iter()
            .copied()
            .chain(self.description.extensions.iter().map(String::as_str))
            .collect()
    }
    /// 内置格式直接保持原语义；扩展格式走受管core调用并校验正文连续性。
    pub(crate) async fn read(
        &self,
        path: &Path,
        text: String,
        kind: Kind,
        metadata_only: bool,
    ) -> SourceResult<Output> {
        let format = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        let fail = |kind| SourceError::new(kind, path);
        let output = self
            .client
            .read(Input {
                format: format.into(),
                text: text.clone(),
                kind: kind.clone(),
                metadata_only,
            })
            .await
            .map_err(|_| fail(SourceErrorKind::ReaderUnavailable))?
            .map_err(|failure| {
                fail(match failure {
                    magumu_document_reader::Failure::TooLarge => {
                        SourceErrorKind::TooLarge
                    }
                    magumu_document_reader::Failure::InvalidMetadata => {
                        SourceErrorKind::InvalidFrontmatter
                    }
                    magumu_document_reader::Failure::UnsupportedFormat => {
                        SourceErrorKind::UnsupportedFormat
                    }
                })
            })?;
        if output.implementation != self.description.implementation
            || metadata_only && !output.body.is_empty()
            || !metadata_only && !text.ends_with(&output.body)
            || kind == Kind::Instruction
                && !metadata_only
                && output.body != text
            || kind != Kind::Instruction && output.metadata.is_none()
        {
            return Err(fail(SourceErrorKind::InvalidReader));
        }
        Ok(output)
    }
    pub(crate) fn implementation(&self) -> &str {
        &self.description.implementation
    }
    /// 角色file已由配置来源按批准根读取；扩展格式沿同一Reader解释指令身份。
    pub async fn validate_roles(
        &self,
        snapshot: &super::ConfigSnapshot,
    ) -> SourceResult<()> {
        for role in &snapshot.config.roles {
            if let Some(path) = &role.system_prompt_file {
                let extension = path.extension().and_then(|e| e.to_str());
                if extension.is_some_and(|e| {
                    self.description.extensions.iter().any(|s| s == e)
                }) {
                    self.read(
                        path,
                        role.system_prompt.clone(),
                        Kind::Instruction,
                        false,
                    )
                    .await?;
                }
            }
        }
        Ok(())
    }
}
fn configuration(
    error: impl std::fmt::Display,
) -> magumu_run_controller::Error {
    magumu_run_controller::Error::Configuration(error.to_string())
}
