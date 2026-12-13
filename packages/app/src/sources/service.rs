//! 可信宿主来源服务。普通工具目录不会自动获得完整指令或重载权限。
//!
//! 配置清单来自启动快照，指令发布权归注入的 InstructionStore
//! component_interface 保留桥接错误与 SourceFailure 业务错误两层边界
use super::{ConfigSnapshot, InstructionStore};
use composition_compat::{
    ComponentValue, ExportObject, GuestContext, LocalExecutor, Object,
    component_interface,
};
use magumu_context::InstructionSnapshotExt;
use magumu_run_controller::instructions::{
    InstructionInventory, InstructionSnapshot,
};
use magumu_session_api::components::instruction_preparation::{
    InstructionPreparationBackend, InstructionPreparationService,
};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "app.source_failure", version = 2)]
/// 来源服务的业务失败 DTO；桥接错误由外层 composition_compat::Result 表达
pub struct SourceFailure {
    /// 来源读取或作用域校验失败的分类
    pub kind: super::SourceErrorKind,
    /// 展示路径；不用于反向解析或授权。
    pub path: String,
    /// 原配置错误的展示诊断，保留行列和固定处理提示。
    pub configuration_detail: Option<String>,
}
impl From<super::SourceError> for SourceFailure {
    fn from(error: super::SourceError) -> Self {
        let configuration_detail = (error.diagnostic.is_some()
            || matches!(
                error.kind,
                super::SourceErrorKind::RemovedConfigVersion
                    | super::SourceErrorKind::RemovedAdapterVersion
            ))
        .then(|| error.to_string());
        Self {
            kind: error.kind,
            path: error.path.display().to_string(),
            configuration_detail,
        }
    }
}
impl SourceFailure {
    /// 将来源失败转换为会话错误，保留工作区诊断和配置位置。
    pub fn into_agent_error(self) -> magumu_run_controller::Error {
        use magumu_run_controller::Error;
        if let Some(diagnostic) =
            self.kind.workspace_diagnostic(self.path.clone())
        {
            return Error::WorkspaceUnavailable(diagnostic);
        }
        Error::Configuration(self.configuration_detail.unwrap_or_else(|| {
            format!("来源错误 {:?}: {}", self.kind, self.path)
        }))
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
                    canonical_path: (s.status == "loaded")
                        .then(|| s.path.display().to_string()),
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
#[component(contracts = source_contracts(), exports = export_sources)]
/// 可信宿主来源门面；指令发布权仍归注入的 InstructionStore
pub struct SourceService {
    #[input]
    application: composition_host::Application,
    #[input]
    instructions: InstructionStore,
    #[input]
    configuration: ConfigInventory,
    #[input]
    frozen_agents: RefCell<BTreeMap<u64, FrozenAgent>>,
}
#[derive(Clone)]
/// 同一 Agent 各会话共用的冻结来源正文。
pub struct FrozenAgent {
    batch: Rc<super::instructions::AgentPromptBatch>,
}

fn source_contracts() -> Vec<composition_compat::Contract> {
    vec![
        SourceService::contract(),
        InstructionPreparationService::contract(),
    ]
}

fn export_sources(
    instance: Rc<SourceService>,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Vec<Object>> {
    let preparation = InstructionPreparationService::new(instance.clone());
    Ok(vec![
        instance.export(&executor, owner.clone())?,
        Rc::new(preparation).export(&executor, owner)?,
    ])
}

impl InstructionPreparationBackend for SourceService {
    fn release(&self, session: u64) -> PreparationFuture<'_> {
        Box::pin(async move {
            self.frozen_agents.borrow_mut().remove(&session);
            Ok(Ok(()))
        })
    }
    fn freeze(
        &self,
        session: u64,
        scope: magumu_run_controller::instructions::InstructionScope,
    ) -> PreparationFuture<'_> {
        Box::pin(async move {
            Ok(self
                .freeze_agent_instructions(session, scope)
                .await?
                .map_err(SourceFailure::into_agent_error))
        })
    }

    fn inherit(&self, session: u64, source: u64) -> PreparationFuture<'_> {
        Box::pin(async move {
            let mut agents = self.frozen_agents.borrow_mut();
            let Some(frozen) = agents.get(&source).cloned() else {
                return Ok(Err(magumu_session_api::Error::Configuration(
                    format!("缺少 Agent 指令快照：session {source}"),
                )));
            };
            agents.entry(session).or_insert(frozen);
            Ok(Ok(()))
        })
    }
}
type PreparationFuture<'a> = futures_util::future::LocalBoxFuture<
    'a,
    composition_compat::Result<magumu_session_api::Result<()>>,
>;
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "app.prompt_snapshot", version = 1)]
/// 同批发布的来源指令、角色与模型层，供可信投影者只读消费。
pub struct PromptSnapshot {
    /// 当前工作区的来源正文及审计代次。
    pub instructions: InstructionSnapshot,
    /// 显式角色身份匹配的已发布正文；无覆盖时沿用调用方快照。
    pub role: Option<Vec<magumu_run_controller::InstructionSection>>,
    /// 同代次的目标模型选择，包含正文与完整来源元数据。
    pub model: Option<super::model_prompts::Selection>,
}

#[component_interface(namespace = "app", name = "sources", version = 3)]
impl SourceService {
    /// Agent 创建提交前读取来源；同一会话身份重复准备时复用原冻结值。
    pub async fn freeze_agent_instructions(
        &self,
        session: u64,
        scope: magumu_run_controller::instructions::InstructionScope,
    ) -> composition_compat::Result<Result<(), SourceFailure>> {
        if self.frozen_agents.borrow().contains_key(&session) {
            return Ok(Ok(()));
        }
        let (Ok(workspace), Ok(active)) = (
            std::path::PathBuf::try_from(scope.workspace),
            std::path::PathBuf::try_from(scope.active),
        ) else {
            return Ok(Err(SourceFailure {
                kind: super::SourceErrorKind::InvalidScope,
                path: String::new(),
                configuration_detail: None,
            }));
        };
        let snapshot = match self
            .instructions
            .freeze_agent_batch(&workspace, &active)
            .await
        {
            Ok(snapshot) => snapshot,
            Err(error) => return Ok(Err(error.into())),
        };
        self.frozen_agents
            .borrow_mut()
            .entry(session)
            .or_insert_with(|| FrozenAgent { batch: snapshot });
        Ok(Ok(()))
    }

    /// 读取创建时已冻结的 Agent 正文；缺少准备阶段时显式报错。
    pub async fn prompt_snapshot_for_agent(
        &self,
        session: u64,
        scope: magumu_run_controller::instructions::InstructionScope,
        role: Option<String>,
        target: Option<super::model_prompts::ModelTarget>,
    ) -> composition_compat::Result<Result<PromptSnapshot, SourceFailure>> {
        let frozen = self.frozen_agents.borrow().get(&session).cloned();
        let Some(frozen) = frozen else {
            return Ok(Err(SourceFailure {
                kind: super::SourceErrorKind::InvalidScope,
                path: format!("agent-session:{session}"),
                configuration_detail: None,
            }));
        };
        let Ok(_workspace) = std::path::PathBuf::try_from(scope.workspace)
        else {
            return Ok(Err(SourceFailure {
                kind: super::SourceErrorKind::InvalidScope,
                path: String::new(),
                configuration_detail: None,
            }));
        };
        let result = frozen
            .batch
            .select(role.as_deref(), target.as_ref())
            .map(|batch| PromptSnapshot {
                instructions: (*batch.instructions).clone(),
                role: batch.role,
                model: batch.model,
            })
            .map_err(Into::into);
        Ok(result)
    }

    /// 返回启动时配置清单；只克隆内存值，无来源 I/O
    pub fn config_sources(
        &self,
    ) -> composition_compat::Result<ConfigInventory> {
        Ok(self.configuration.clone())
    }
    /// 返回当前主指令快照的来源清单，不暴露正文或重新读盘
    pub fn instruction_sources(
        &self,
    ) -> composition_compat::Result<InstructionInventory> {
        Ok(self.instructions.snapshot().inventory())
    }
    /// 完整正文只交给明确依赖此接口的可信上下文提供者。
    pub fn instruction_snapshot(
        &self,
    ) -> composition_compat::Result<InstructionSnapshot> {
        Ok((*self.instructions.snapshot()).clone())
    }
    /// 按宿主冻结的 scope 取得正文；首次作用域准备可能同步读盘
    /// 路径表示、边界与预算失败在内层 SourceFailure 中返回，不发布部分结果
    pub async fn instruction_snapshot_for(
        &self,
        scope: magumu_run_controller::instructions::InstructionScope,
    ) -> composition_compat::Result<Result<InstructionSnapshot, SourceFailure>>
    {
        let workspace = match std::path::PathBuf::try_from(scope.workspace) {
            Ok(path) => path,
            Err(_) => {
                return Ok(Err(SourceFailure {
                    kind: super::SourceErrorKind::InvalidScope,
                    path: String::new(),
                    configuration_detail: None,
                }));
            }
        };
        let active = match std::path::PathBuf::try_from(scope.active) {
            Ok(path) => path,
            Err(_) => {
                return Ok(Err(SourceFailure {
                    kind: super::SourceErrorKind::InvalidScope,
                    path: String::new(),
                    configuration_detail: None,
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

    /// Instructions, role and model are copied from one immutable publication.
    pub async fn prompt_snapshot_for(
        &self,
        scope: magumu_run_controller::instructions::InstructionScope,
        role: Option<String>,
        target: Option<super::model_prompts::ModelTarget>,
    ) -> composition_compat::Result<Result<PromptSnapshot, SourceFailure>> {
        let (Ok(workspace), Ok(active)) = (
            std::path::PathBuf::try_from(scope.workspace),
            std::path::PathBuf::try_from(scope.active),
        ) else {
            return Ok(Err(SourceFailure {
                kind: super::SourceErrorKind::InvalidScope,
                path: String::new(),
                configuration_detail: None,
            }));
        };
        Ok(self
            .instructions
            .prompt_snapshot_for_async(
                &workspace,
                &active,
                role.as_deref(),
                target.as_ref(),
            )
            .await
            .map(|batch| PromptSnapshot {
                instructions: (*batch.instructions).clone(),
                role: batch.role,
                model: batch.model,
            })
            .map_err(Into::into))
    }
    /// 整批重载已发现作用域并返回新清单；内层失败保留全部旧快照
    pub async fn reload_instructions(
        &self,
    ) -> composition_compat::Result<Result<InstructionInventory, SourceFailure>>
    {
        let roles = self.current_roles().await?;
        Ok(self
            .instructions
            .reload_with_role_snapshot(roles)
            .await
            .map(|s| s.inventory())
            .map_err(Into::into))
    }
}

impl SourceService {
    async fn current_roles(
        &self,
    ) -> composition_compat::Result<
        Option<std::collections::BTreeMap<String, magumu_run_controller::Role>>,
    > {
        use magumu_run_controller::components::coordinator::{
            CoordinatorServiceClient, INTERFACE,
        };
        if self.application.provider(INTERFACE).await?.is_none() {
            return Ok(None);
        }
        let scope = self
            .application
            .scope("prompt.reload", vec![INTERFACE.into()])
            .await?;
        let result = async {
            let object = scope.require(INTERFACE).await?;
            let client =
                CoordinatorServiceClient::new(object, scope.context())?;
            let snapshot = client.snapshot().await?.map_err(|_| {
                composition_compat::Error::ValueType("角色快照读取失败")
            })?;
            Ok(Some(snapshot.roles))
        }
        .await;
        let cleanup = scope.close().await;
        result.and_then(|roles| cleanup.map(|_| roles))
    }
}
/// 在应用中装配来源服务；桥接/装配失败映射为 Protocol
/// 生命周期由 Application 管理，不启动后台读取任务
pub async fn install(
    app: &composition_host::Application,
    instructions: InstructionStore,
    configuration: ConfigInventory,
) -> magumu_run_controller::Result<()> {
    app.install::<SourceService>(SourceServiceInputs {
        application: app.clone(),
        instructions,
        configuration,
        frozen_agents: RefCell::default(),
    })
    .await
    .map_err(|e| magumu_run_controller::Error::Protocol(e.to_string()))?;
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
        "指令版本 {} · 摘要 {}",
        info.generation, info.digest
    )];
    for source in info.sources {
        lines.push(format!(
            "{} | {} | {} | {} bytes | {}",
            source.scope,
            source.status,
            source.path,
            source.bytes,
            source.digest
        ));
    }
    lines.join("\n")
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use magumu_session_api::{
        components::instruction_preparation::{
            INTERFACE, InstructionPreparationServiceClient,
        },
        instructions::InstructionScope,
    };

    #[tokio::test]
    async fn instruction_freeze_release_shares_body_and_catalog_without_request_io()
     {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let workspace = root.path().join("project");
                let global = root.path().join("global");
                std::fs::create_dir_all(workspace.join(".git")).unwrap();
                std::fs::create_dir_all(
                    workspace.join(".magumu/model-prompts"),
                )
                .unwrap();
                std::fs::create_dir_all(&global).unwrap();
                let rule = workspace.join("AGENTS.md");
                let model =
                    workspace.join(".magumu/model-prompts/future-model.md");
                std::fs::write(&rule, "original agent body").unwrap();
                std::fs::write(&model, "original future model").unwrap();
                let project = super::super::ProjectScope::discover(
                    &workspace, &workspace, true,
                )
                .unwrap();
                let catalog = super::super::model_prompts::ModelPrompts::new(
                    global.clone(),
                    project.clone(),
                    &super::super::ConfigSnapshot::demo(),
                )
                .unwrap();
                let instructions =
                    InstructionStore::open(super::super::InstructionLoader {
                        global,
                        project,
                    })
                    .unwrap()
                    .with_model_prompts(catalog);
                let app = composition_host::Application::new();
                app.start().await.unwrap();
                let source = Rc::new(SourceService {
                    application: app.clone(),
                    instructions,
                    configuration: ConfigInventory {
                        sources: vec![],
                        winners: vec![],
                    },
                    frozen_agents: RefCell::default(),
                });
                let exported = source.clone();
                app.provide(
                    SourceService::contract(),
                    move |owner, executor| {
                        let source = exported.clone();
                        Box::pin(async move { source.export(&executor, owner) })
                    },
                )
                .await
                .unwrap();
                let exported = source.clone();
                app.provide(
                    InstructionPreparationService::contract(),
                    move |owner, executor| {
                        let source = exported.clone();
                        Box::pin(async move {
                            Rc::new(InstructionPreparationService::new(source))
                                .export(&executor, owner)
                        })
                    },
                )
                .await
                .unwrap();
                let scope = app
                    .scope(
                        "instruction-freeze-test",
                        vec!["app.sources/v3".into(), INTERFACE.into()],
                    )
                    .await
                    .unwrap();
                let preparation = InstructionPreparationServiceClient::new(
                    scope.require(INTERFACE).await.unwrap(),
                    scope.context(),
                )
                .unwrap();
                let prompts = SourceServiceClient::new(
                    scope.require("app.sources/v3").await.unwrap(),
                    scope.context(),
                )
                .unwrap();
                let location = InstructionScope {
                    workspace: workspace.clone().into(),
                    active: workspace.clone().into(),
                };
                preparation
                    .freeze(1, location.clone())
                    .await
                    .unwrap()
                    .unwrap();
                let missing = root.path().join("removed-agent");
                let unavailable = InstructionScope {
                    workspace: missing.clone().into(),
                    active: missing.clone().into(),
                };
                let error = preparation.freeze(12, unavailable).await.unwrap();
                assert_eq!(error, Err(magumu_session_api::Error::WorkspaceUnavailable(
                    magumu_session_api::WorkspaceDiagnostic {
                        path: missing.display().to_string(),
                        reason: magumu_session_api::WorkspaceFailure::Missing,
                        operation: magumu_session_api::WorkspaceOperation::OpenWorkspace,
                    },
                )));
                std::fs::write(&rule, "new agent body").unwrap();
                std::fs::write(&model, "new future model").unwrap();
                let target = Some(super::super::model_prompts::ModelTarget {
                    alias: "unlisted/provider".into(),
                    model: "future-model".into(),
                });
                for id in 2..12 {
                    preparation.inherit(id, 1).await.unwrap().unwrap();
                    let body = prompts
                        .prompt_snapshot_for_agent(
                            id,
                            location.clone(),
                            None,
                            target.clone(),
                        )
                        .await
                        .unwrap()
                        .unwrap();
                    assert!(
                        body.instructions.sections.iter().any(
                            |section| section.text == "original agent body"
                        )
                    );
                    assert_eq!(
                        body.model.unwrap().section.unwrap().text,
                        "original future model"
                    );
                    preparation.release(id).await.unwrap().unwrap();
                    assert_eq!(source.frozen_agents.borrow().len(), 1);
                    let parent = prompts
                        .prompt_snapshot_for_agent(
                            1,
                            location.clone(),
                            None,
                            target.clone(),
                        )
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(
                        parent.model.unwrap().section.unwrap().text,
                        "original future model"
                    );
                }
                preparation
                    .freeze(20, location.clone())
                    .await
                    .unwrap()
                    .unwrap();
                std::fs::remove_dir_all(&workspace).unwrap();
                let newest = prompts
                    .prompt_snapshot_for_agent(
                        20,
                        location.clone(),
                        None,
                        target.clone(),
                    )
                    .await
                    .unwrap()
                    .unwrap();
                assert!(
                    newest
                        .instructions
                        .sections
                        .iter()
                        .any(|section| section.text == "new agent body")
                );
                assert_eq!(
                    newest.model.unwrap().section.unwrap().text,
                    "new future model"
                );
                let parent = prompts
                    .prompt_snapshot_for_agent(1, location, None, target)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    parent.model.unwrap().section.unwrap().text,
                    "original future model"
                );
                preparation.release(1).await.unwrap().unwrap();
                preparation.release(20).await.unwrap().unwrap();
                assert!(source.frozen_agents.borrow().is_empty());
                scope.close().await.unwrap();
                app.shutdown().await.unwrap();
            })
            .await;
    }
}
