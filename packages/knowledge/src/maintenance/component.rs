//! 仅供可信宿主的维护控制接口；不挂到模型工具目录
use super::*;
use composition_compat::component_interface;
use std::rc::Rc;

/// 独立的可信维护控制能力；不能加入ctx_*模型工具目录
/// 宿主必须先disable并收尾serve，再退役服务。装配本身不启动后台工作
#[derive(composition_host::Component)]
pub struct MaintenanceControl {
    /// 共享的 LocalSet 维护权威，装配不启动 serve
    #[input]
    pub runner: Rc<MaintenanceRunner>,
}
#[component_interface(
    namespace = "agent",
    name = "knowledge_jobs",
    version = 1
)]
impl MaintenanceControl {
    /// 读取运行时总开关，不发起维护工作
    pub fn enabled(&self) -> composition_compat::Result<bool> {
        Ok(self.runner.enabled())
    }
    /// 切换总开关；停用取消在途操作，旧请求不会因再启用复活
    pub fn set_enabled(&self, enabled: bool) -> composition_compat::Result<()> {
        self.runner.set_enabled(enabled);
        Ok(())
    }
    /// 显式运行工作并返回持久 handoff；内层保留租约/预算/授权/取消错误
    ///
    /// prefix 仅供 Historian，真实执行与资源清理由共享 runner 管理
    pub async fn run_job(
        &self,
        kind: JobKind,
        prefix: Option<ClosedPrefix>,
    ) -> composition_compat::Result<Result<Publication>> {
        Ok(self.runner.run(kind, prefix).await)
    }
}
