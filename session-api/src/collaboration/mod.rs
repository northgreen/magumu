//! 群协作动作、失败及持久状态。
mod types;
use composition_compat::{ComponentValue, PortableValue};
use serde::{Deserialize, Serialize};
pub use types::*;
/// 由宿主单写者持有的群协作状态。
#[derive(
    Clone,
    Debug,
    Default,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.collaboration.state", version = 1)]
#[serde(deny_unknown_fields)]
pub struct State {
    /// 已接受的协调者路由，原消息和投递身份保持唯一。
    #[serde(default)]
    pub routes: Vec<RoutingDecision>,
    /// 群任务关联，Task状态保持由外围唯一目录拥有。
    #[serde(default)]
    pub tasks: Vec<TaskLink>,
    /// 按创建顺序保存的群组。
    #[serde(default)]
    pub groups: Vec<Group>,
    /// 按接受顺序保存的消息。
    #[serde(default)]
    pub messages: Vec<GroupMessage>,
    /// 由宿主维护的历史来源关联。
    #[serde(default)]
    pub origins: Vec<Origin>,
}
