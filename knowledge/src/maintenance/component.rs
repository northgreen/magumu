use super::*;
use composition_compat::component_interface;
use std::rc::Rc;

/// 独立的可信维护控制能力；不能加入ctx_*模型工具目录
/// 宿主必须先disable并收尾serve，再退役服务。装配本身不启动后台工作
#[derive(composition_host::Component)]
pub struct MaintenanceControl {
    #[input]
    pub runner: Rc<MaintenanceRunner>,
}
#[component_interface(namespace = "agent", name = "knowledge_jobs", version = 1)]
impl MaintenanceControl {
    pub fn enabled(&self) -> composition_compat::Result<bool> {
        Ok(self.runner.enabled())
    }
    pub fn set_enabled(&self, enabled: bool) -> composition_compat::Result<()> {
        self.runner.set_enabled(enabled);
        Ok(())
    }
    pub async fn run_job(
        &self,
        kind: JobKind,
        prefix: Option<ClosedPrefix>,
    ) -> composition_compat::Result<Result<Publication>> {
        Ok(self.runner.run(kind, prefix).await)
    }
}
