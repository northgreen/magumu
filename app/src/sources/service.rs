//! 可信宿主来源服务。普通工具目录不会自动获得完整指令或重载权限。
use super::{ConfigSnapshot, InstructionStore};
use composition_compat::{ComponentValue, component_interface};
use next_agent::instructions::{InstructionInventory, InstructionSnapshot};

#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "app.source_failure", version = 1)]
pub struct SourceFailure {
    pub kind: super::SourceErrorKind,
    /// 展示路径；不用于反向解析或授权。
    pub path: String,
}
impl From<super::SourceError> for SourceFailure {
    fn from(error: super::SourceError) -> Self {
        Self {
            kind: error.kind,
            path: error.path.display().to_string(),
        }
    }
}
impl SourceFailure {
    pub fn into_agent_error(self) -> next_agent::Error {
        next_agent::Error::Configuration(format!("来源错误 {:?}: {}", self.kind, self.path))
    }
}

#[derive(Clone, ComponentValue)]
#[component_value(name = "app.config_source", version = 1)]
pub struct ConfigSourceInfo {
    pub path: String,
    pub canonical_path: Option<String>,
    pub base_directory: String,
    pub status: String,
    pub digest: String,
}
#[derive(Clone, ComponentValue)]
#[component_value(name = "app.config_winner", version = 1)]
pub struct ConfigWinner {
    pub key: String,
    pub path: String,
}
#[derive(Clone, ComponentValue)]
#[component_value(name = "app.config_inventory", version = 1)]
pub struct ConfigInventory {
    pub sources: Vec<ConfigSourceInfo>,
    pub winners: Vec<ConfigWinner>,
}
impl ConfigSnapshot {
    pub fn inventory(&self) -> ConfigInventory {
        ConfigInventory {
            sources: self
                .sources
                .iter()
                .map(|s| ConfigSourceInfo {
                    path: s.logical_path.display().to_string(),
                    canonical_path: (s.status == "loaded").then(|| s.path.display().to_string()),
                    base_directory: s
                        .path
                        .parent()
                        .unwrap_or(std::path::Path::new("."))
                        .display()
                        .to_string(),
                    status: s.status.clone(),
                    digest: s.digest.clone(),
                })
                .collect(),
            winners: self
                .winners
                .iter()
                .map(|(key, path)| ConfigWinner {
                    key: key.clone(),
                    path: path.display().to_string(),
                })
                .collect(),
        }
    }
}
#[derive(composition_host::Component)]
pub struct SourceService {
    #[input]
    instructions: InstructionStore,
    #[input]
    configuration: ConfigInventory,
}
#[component_interface(namespace = "app", name = "sources", version = 1)]
impl SourceService {
    pub fn config_sources(&self) -> composition_compat::Result<ConfigInventory> {
        Ok(self.configuration.clone())
    }
    pub fn instruction_sources(&self) -> composition_compat::Result<InstructionInventory> {
        Ok(self.instructions.snapshot().inventory())
    }
    /// 完整正文只交给明确依赖此接口的可信上下文提供者。
    pub fn instruction_snapshot(&self) -> composition_compat::Result<InstructionSnapshot> {
        Ok((*self.instructions.snapshot()).clone())
    }
    pub fn instruction_snapshot_for(
        &self,
        scope: next_agent::instructions::InstructionScope,
    ) -> composition_compat::Result<Result<InstructionSnapshot, SourceFailure>> {
        let workspace = match std::path::PathBuf::try_from(scope.workspace) {
            Ok(path) => path,
            Err(_) => {
                return Ok(Err(SourceFailure {
                    kind: super::SourceErrorKind::InvalidScope,
                    path: String::new(),
                }));
            }
        };
        let active = match std::path::PathBuf::try_from(scope.active) {
            Ok(path) => path,
            Err(_) => {
                return Ok(Err(SourceFailure {
                    kind: super::SourceErrorKind::InvalidScope,
                    path: String::new(),
                }));
            }
        };
        Ok(self
            .instructions
            .snapshot_for(&workspace, &active)
            .map(|snapshot| (*snapshot).clone())
            .map_err(Into::into))
    }
    pub fn reload_instructions(
        &self,
    ) -> composition_compat::Result<Result<InstructionInventory, SourceFailure>> {
        Ok(self
            .instructions
            .reload()
            .map(|s| s.inventory())
            .map_err(Into::into))
    }
}
pub async fn install(
    app: &composition_host::Application,
    instructions: InstructionStore,
    configuration: ConfigInventory,
) -> next_agent::Result<()> {
    app.install::<SourceService>(SourceServiceInputs {
        instructions,
        configuration,
    })
    .await
    .map_err(|e| next_agent::Error::Protocol(e.to_string()))?;
    Ok(())
}

pub fn format_configuration(info: ConfigInventory) -> String {
    let mut lines = vec!["配置来源（只显示路径与键，不显示值）".into()];
    for source in info.sources {
        lines.push(format!(
            "{} | {} | base={} | {}",
            source.status, source.path, source.base_directory, source.digest
        ));
    }
    for winner in info.winners {
        lines.push(format!("{} <- {}", winner.key, winner.path));
    }
    lines.join("\n")
}
pub fn format_instructions(info: InstructionInventory) -> String {
    let mut lines = vec![format!(
        "指令 generation={} digest={}",
        info.generation, info.digest
    )];
    for source in info.sources {
        lines.push(format!(
            "{} | {} | {} | {} bytes | {}",
            source.scope, source.status, source.path, source.bytes, source.digest
        ));
    }
    lines.join("\n")
}
