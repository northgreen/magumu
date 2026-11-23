//! 语义能力的跨语言DTO；Provider连接配置与JSON编码不进入本协议。
use composition_compat::ComponentValue;

#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.embed_request", version = 1)]
pub struct EmbedRequest {
    pub provider: String,
    pub endpoint: String,
    pub model: String,
    pub dimensions: u32,
    pub generation: u64,
    pub text: String,
}
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.embed_reply", version = 1)]
pub struct EmbedReply {
    pub model: String,
    pub generation: u64,
    pub vector: Vec<f64>,
    pub input_tokens: u64,
}
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.rerank_request", version = 1)]
pub struct RerankRequest {
    pub provider: String,
    pub endpoint: String,
    pub model: String,
    pub generation: u64,
    pub query: String,
    pub documents: Vec<String>,
}
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.rerank_reply", version = 1)]
pub struct RerankReply {
    pub model: String,
    pub generation: u64,
    pub order: Vec<u32>,
    pub input_tokens: u64,
}
