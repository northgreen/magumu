//! 对外协议保留业务失败分支；core通道只承载调用和生命周期失败
use super::*;

#[component_interface(namespace = "composition", name = "graph_control", version = 1)]
impl GraphControl {
    pub async fn replace(&self, revision: u64, candidate: u64) -> Result<GraphReply<u64>> {
        Ok(self
            .control
            .replace(revision, candidate)
            .await
            .map_err(Into::into))
    }
    pub fn inspect(&self) -> Result<GraphReply<GraphSnapshot>> {
        Ok(self.control.inspect().map_err(Into::into))
    }
    pub fn define(&self, revision: u64, definition: AssemblyDefinition) -> Result<GraphReply<u64>> {
        Ok(self
            .control
            .define(revision, definition)
            .map_err(Into::into))
    }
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
    pub async fn difference(&self, candidate: u64) -> Result<GraphReply<CandidateDifference>> {
        Ok(self.control.difference(candidate).await.map_err(Into::into))
    }
    pub fn discard(&self, candidate: u64) -> Result<GraphReply<bool>> {
        Ok(self.control.discard(candidate).map_err(Into::into))
    }
    pub async fn mount(&self, revision: u64, candidate: u64) -> Result<GraphReply<u64>> {
        Ok(self
            .control
            .mount(revision, candidate)
            .await
            .map_err(Into::into))
    }
    pub async fn retire(&self, revision: u64, instance: u64) -> Result<GraphReply<u64>> {
        Ok(self
            .control
            .retire(revision, instance)
            .await
            .map_err(Into::into))
    }
    pub fn grant(&self, caller: GuestContext) -> Result<GraphReply<GraphGrant>> {
        Ok(self.control.grant(caller).map_err(Into::into))
    }
    pub fn revoke(&self, grant: u64) -> Result<GraphReply<()>> {
        Ok(self.control.revoke(grant).map_err(Into::into))
    }
}
