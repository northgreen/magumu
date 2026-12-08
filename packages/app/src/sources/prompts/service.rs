//! Trusted preset publishing interface, separate from Skills and system instructions.
use super::{Catalog, Snapshot};
use composition_compat::component_interface;
#[derive(composition_host::Component)]
/// 预设目录的受管门面，来源与代次校验仍由唯一 Catalog 执行。
pub struct PromptService {
    #[input]
    catalog: Catalog,
}
#[component_interface(namespace = "app", name = "prompts", version = 1)]
impl PromptService {
    /// 读取目录元数据快照，不加载正文。
    pub fn snapshot(&self) -> composition_compat::Result<Snapshot> {
        Ok(self.catalog.snapshot())
    }
    /// 原子重载目录；内层错误保留业务诊断，失败不替换旧快照。
    pub async fn reload(
        &self,
    ) -> composition_compat::Result<magumu_run_controller::Result<Snapshot>>
    {
        Ok(self
            .catalog
            .reload_async()
            .await
            .map_err(super::source_error))
    }
    /// 为明确工作区展开匹配代次的预设，输出只作为用户消息或草稿。
    pub async fn expand_for(
        &self,
        workspace: magumu_run_controller::protocol::PathValue,
        name: String,
        generation: u64,
        args: String,
    ) -> composition_compat::Result<magumu_run_controller::Result<String>> {
        let Ok(workspace) = std::path::PathBuf::try_from(workspace) else {
            return Ok(Err(magumu_run_controller::Error::InvalidArguments(
                "prompt workspace".into(),
            )));
        };
        Ok(self
            .catalog
            .expand_for_async(&workspace, &name, generation, &args)
            .await)
    }
    /// 删除当前项目来源并使旧代次调用失效，保留全局预设。
    pub fn revoke_project(&self) -> composition_compat::Result<()> {
        self.catalog.revoke_project();
        Ok(())
    }
}
/// 将唯一目录安装到 Application，供可信命令处理器通过 core 访问。
pub async fn install(
    app: &composition_host::Application,
    catalog: Catalog,
) -> magumu_run_controller::Result<()> {
    app.install::<PromptService>(PromptServiceInputs { catalog })
        .await
        .map_err(|e| magumu_run_controller::Error::Protocol(e.to_string()))?;
    Ok(())
}
