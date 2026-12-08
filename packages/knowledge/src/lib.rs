//! 独立项目知识、授权检索与显式启用的后台维护；不拥有原始会话
mod component;
/// 知识配置声明，不初始化数据库或后台任务。
pub mod configuration;
mod maintenance;
mod metrics;
mod mutations;
mod schema;
mod search;
/// 语义能力协议、HTTP编解码与纯知识校验。
pub mod semantic;
mod store;
mod types;
mod vector_async;
pub use metrics::StorageMetrics;

pub use component::*;
pub use maintenance::*;
pub use search::*;
pub use store::KnowledgeStore;
pub use types::*;
mod originals;
pub use originals::*;
