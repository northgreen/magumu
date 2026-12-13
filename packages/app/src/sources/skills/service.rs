//! 技能发布权的受管门面；目录与正文读取均沿用 core 调用。
use super::{SkillCatalog, Snapshot};
use crate::sources::service::SourceFailure;
use composition_compat::component_interface;

/// 由可信宿主安装的目录服务，普通模型工具无法取得发布权。
#[derive(composition_host::Component)]
pub struct SkillService {
    #[input]
    catalog: SkillCatalog,
}
#[component_interface(namespace = "app", name = "skills", version = 2)]
impl SkillService {
    /// 冻结当前元数据，无正文读取。
    pub fn snapshot(&self) -> composition_compat::Result<Snapshot> {
        Ok((*self.catalog.snapshot()).clone())
    }
    /// 跨工作区只发布同信任边界内的技能。
    pub fn snapshot_for(
        &self,
        workspace: magumu_run_controller::protocol::PathValue,
    ) -> composition_compat::Result<Result<Snapshot, SourceFailure>> {
        let Ok(path) = std::path::PathBuf::try_from(workspace) else {
            return Ok(Err(SourceFailure {
                kind: crate::sources::SourceErrorKind::InvalidScope,
                path: String::new(),
                configuration_detail: None,
            }));
        };
        Ok(self.catalog.snapshot_for(&path).map_err(Into::into))
    }
    /// 原子重载目录；失败保留旧快照。
    pub async fn reload(
        &self,
    ) -> composition_compat::Result<Result<Snapshot, SourceFailure>> {
        Ok(self
            .catalog
            .reload_async()
            .await
            .map(|s| (*s).clone())
            .map_err(Into::into))
    }
    /// 用户显式使用才展开正文，参数原文保留。
    pub async fn expand(
        &self,
        name: String,
        generation: u64,
        args: String,
    ) -> composition_compat::Result<Result<String, SourceFailure>> {
        Ok(self
            .catalog
            .expand_async(&name, generation, &args)
            .await
            .map_err(Into::into))
    }
    /// 目标工作区须能看到该项；目录存在本身并非跨工作区授权。
    pub async fn expand_for(
        &self,
        workspace: magumu_run_controller::protocol::PathValue,
        name: String,
        generation: u64,
        args: String,
    ) -> composition_compat::Result<Result<String, SourceFailure>> {
        let visible = self.snapshot_for(workspace)?;
        match visible {
            Ok(snapshot) if snapshot.skills.iter().any(|s| s.name == name) => {
                self.expand(name, generation, args).await
            }
            Err(error) => Ok(Err(error)),
            Ok(_) => Ok(Err(SourceFailure {
                kind: crate::sources::SourceErrorKind::OutsideTrustedRoot,
                path: name,
                configuration_detail: None,
            })),
        }
    }
    /// 可信宿主撤回项目批准，立即让旧候选失效。
    pub fn revoke_project(
        &self,
    ) -> composition_compat::Result<Result<(), SourceFailure>> {
        Ok(self.catalog.revoke_project().map_err(Into::into))
    }
}
/// 安装独立技能服务；生命周期由同一 Application 管理。
pub async fn install(
    app: &composition_host::Application,
    catalog: SkillCatalog,
) -> magumu_run_controller::Result<()> {
    app.install::<SkillService>(SkillServiceInputs { catalog })
        .await
        .map_err(|error| {
            magumu_run_controller::Error::Protocol(error.to_string())
        })?;
    Ok(())
}
