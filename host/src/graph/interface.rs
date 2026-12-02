//! 对外协议保留业务失败分支；core通道只承载调用和生命周期失败
use super::*;

#[component_interface(
    namespace = "composition",
    name = "graph_control",
    version = 1
)]
impl GraphControl {
    /// 用已冻结修订替换候选；成功返回实例，业务失败保留GraphFailure分类
    pub async fn replace(
        &self,
        revision: u64,
        candidate: u64,
    ) -> Result<GraphReply<u64>> {
        Ok(self
            .control
            .replace(revision, candidate)
            .await
            .map_err(Into::into))
    }
    /// 读取控制器局部状态，撤权返回Revoked
    pub fn inspect(&self) -> Result<GraphReply<GraphSnapshot>> {
        Ok(self.control.inspect().map_err(Into::into))
    }
    /// 校验修订后存储定义，返回新控制器修订；不激活或迁移状态
    pub fn define(
        &self,
        revision: u64,
        definition: AssemblyDefinition,
    ) -> Result<GraphReply<u64>> {
        Ok(self
            .control
            .define(revision, definition)
            .map_err(Into::into))
    }
    /// 按实际inputs准备整树工厂，await后复核授权和修订，返回候选身份
    pub async fn prepare(
        &self,
        revision: u64,
        name: String,
        inputs: Value,
    ) -> Result<GraphReply<u64>> {
        Ok(self
            .control
            .prepare(revision, name, inputs)
            .await
            .map_err(Into::into))
    }
    /// 比较候选声明与可发现提供者，不创建业务实例或隐式批准替换
    pub async fn difference(
        &self,
        candidate: u64,
    ) -> Result<GraphReply<CandidateDifference>> {
        Ok(self.control.difference(candidate).await.map_err(Into::into))
    }
    /// 丢弃未挂载候选并释放工厂引用，返回是否存在；进行中操作会拒绝
    pub fn discard(&self, candidate: u64) -> Result<GraphReply<bool>> {
        Ok(self.control.discard(candidate).map_err(Into::into))
    }
    /// 新增完整组件树并等待就绪；冲突不替换旧服务，返回安装实例身份
    pub async fn mount(
        &self,
        revision: u64,
        candidate: u64,
    ) -> Result<GraphReply<u64>> {
        Ok(self
            .control
            .mount(revision, candidate)
            .await
            .map_err(Into::into))
    }
    /// 等待已跟踪实例排空并移除，返回新修订；接受后撤权不切断清理
    pub async fn retire(
        &self,
        revision: u64,
        instance: u64,
    ) -> Result<GraphReply<u64>> {
        Ok(self
            .control
            .retire(revision, instance)
            .await
            .map_err(Into::into))
    }
    /// 为实际caller签发子管理能力，祖先撤销会同步影响全部再委托
    pub fn grant(
        &self,
        caller: GuestContext,
    ) -> Result<GraphReply<GraphGrant>> {
        Ok(self.control.grant(caller).map_err(Into::into))
    }
    /// 仅允许撤销本授权子树，不等待Backend或中止已接受的资源回收
    pub fn revoke(&self, grant: u64) -> Result<GraphReply<()>> {
        Ok(self.control.revoke(grant).map_err(Into::into))
    }
}
