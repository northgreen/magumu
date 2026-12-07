//! 同一源码用于内置与晚编译模块；配置能力只能来自requires槽。
use composition_compat::{Component, InterfaceId, Result, component_interface};
use composition_config::{ConfigRef, JsonSchema};
use serde::Deserialize;

/// 独立实例的便携配置。
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "composition_config::schemars")]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// 本实例对外展示的标签。
    pub label: String,
}
fn identity(name: &str) -> InterfaceId {
    InterfaceId {
        namespace: "configured".into(),
        name: name.into(),
        major: 1,
    }
}
#[derive(Component)]
#[component(
    portable, identity = identity(&inputs.instance),
    input_name = "configuration.test.inputs",
)]
pub struct Configured {
    #[config(identity = identity(&inputs.slot))]
    settings: ConfigRef<Settings>,
    #[input]
    instance: String,
    #[input]
    slot: String,
}
#[component_interface(
    namespace = "configured",
    name = "component",
    version = 1,
    portable
)]
impl Configured {
    /// 缺少本次通道时显式拒绝，不复用已经结束的ABI激活请求。
    pub async fn requires_context(&self) -> Result<bool> {
        Ok(self.settings.read().await.is_err())
    }

    /// 读取自身获授的一段配置，不按字符串查询目录。
    pub async fn label(
        &self,
        context: composition_compat::portable::CallContext,
    ) -> Result<String> {
        let snapshot = self.settings.read_in(context).await?;
        Ok(format!(
            "{}:{}:{}",
            self.instance, self.slot, snapshot.value.label
        ))
    }
}
