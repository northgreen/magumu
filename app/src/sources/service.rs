//! 可信宿主来源服务。普通工具目录不会自动获得完整指令或重载权限。
//!
//! 配置清单来自启动快照，指令发布权归注入的 InstructionStore
//! component_interface 保留桥接错误与 SourceFailure 业务错误两层边界
use super::{ConfigSnapshot, InstructionStore};
use composition_compat::{ComponentValue, component_interface};
use magumu_agent::instructions::{InstructionInventory, InstructionSnapshot};

#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "app.source_failure", version = 1)]
/// 来源服务的业务失败 DTO；桥接错误由外层 composition_compat::Result 表达
pub struct SourceFailure {
    /// 来源读取或作用域校验失败的分类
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
    /// 保留分类及展示路径，转换为协调器使用的 Configuration 错误
    pub fn into_agent_error(self) -> magumu_agent::Error {
        magumu_agent::Error::Configuration(format!("来源错误 {:?}: {}", self.kind, self.path))
    }
}

#[derive(Clone, ComponentValue)]
#[component_value(name = "app.config_source", version = 1)]
/// 不含配置正文的单层来源描述
pub struct ConfigSourceInfo {
    /// 逻辑来源路径
    pub path: String,
    /// 仅 loaded 来源具有规范路径
    pub canonical_path: Option<String>,
    /// 来源路径的父目录展示值，不用于授予文件权限
    pub base_directory: String,
    /// 读取状态，含 builtin/loaded/missing/untrusted
    pub status: String,
    /// 来源字节的摘要，未读取时为空
    pub digest: String,
}
#[derive(Clone, ComponentValue)]
#[component_value(name = "app.config_winner", version = 1)]
/// 一个最终配置键的胜出来源，不携带该键的值
pub struct ConfigWinner {
    /// 使用 JSON Pointer 转义的键路径
    pub key: String,
    /// 胜出来源路径或内置标记
    pub path: String,
}
#[derive(Clone, ComponentValue)]
#[component_value(name = "app.config_inventory", version = 1)]
/// 来源命令可展示的启动配置清单，不含值或密钥
pub struct ConfigInventory {
    /// 按读取顺序记录的来源
    pub sources: Vec<ConfigSourceInfo>,
    /// 按键路径排序的胜出来源
    pub winners: Vec<ConfigWinner>,
}
impl ConfigSnapshot {
    /// 将启动快照投影为不含正文的来源清单；不重新读取磁盘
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
/// 可信宿主来源门面；指令发布权仍归注入的 InstructionStore
pub struct SourceService {
    #[input]
    instructions: InstructionStore,
    #[input]
    configuration: ConfigInventory,
}
#[component_interface(namespace = "app", name = "sources", version = 1)]
impl SourceService {
    /// 返回启动时配置清单；只克隆内存值，无来源 I/O
    pub fn config_sources(&self) -> composition_compat::Result<ConfigInventory> {
        Ok(self.configuration.clone())
    }
    /// 返回当前主指令快照的来源清单，不暴露正文或重新读盘
    pub fn instruction_sources(&self) -> composition_compat::Result<InstructionInventory> {
        Ok(self.instructions.snapshot().inventory())
    }
    /// 完整正文只交给明确依赖此接口的可信上下文提供者。
    pub fn instruction_snapshot(&self) -> composition_compat::Result<InstructionSnapshot> {
        Ok((*self.instructions.snapshot()).clone())
    }
    /// 按宿主冻结的 scope 取得正文；首次作用域准备可能同步读盘
    /// 路径表示、边界与预算失败在内层 SourceFailure 中返回，不发布部分结果
    pub async fn instruction_snapshot_for(
        &self,
        scope: magumu_agent::instructions::InstructionScope,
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
            .snapshot_for_async(&workspace, &active)
            .await
            .map(|snapshot| (*snapshot).clone())
            .map_err(Into::into))
    }
    /// 整批重载已发现作用域并返回新清单；内层失败保留全部旧快照
    pub async fn reload_instructions(
        &self,
    ) -> composition_compat::Result<Result<InstructionInventory, SourceFailure>> {
        Ok(self
            .instructions
            .reload_async()
            .await
            .map(|s| s.inventory())
            .map_err(Into::into))
    }
}
/// 在应用中装配来源服务；桥接/装配失败映射为 Protocol
/// 生命周期由 Application 管理，不启动后台读取任务
pub async fn install(
    app: &composition_host::Application,
    instructions: InstructionStore,
    configuration: ConfigInventory,
) -> magumu_agent::Result<()> {
    app.install::<SourceService>(SourceServiceInputs {
        instructions,
        configuration,
    })
    .await
    .map_err(|e| magumu_agent::Error::Protocol(e.to_string()))?;
    Ok(())
}

/// 将配置来源清单转换为命令文本，不读取文件或追加配置值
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
/// 格式化指令代次、摘要与来源元数据，不输出指令正文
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
