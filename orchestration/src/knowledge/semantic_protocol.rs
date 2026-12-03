//! 语义能力的跨语言DTO；Provider连接配置与JSON编码不进入本协议。
use composition_compat::ComponentValue;

/// 显式向量请求；调用前由宿主完成费用准入和 Provider 配额获取
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.embed_request", version = 1)]
pub struct EmbedRequest {
    /// 已配置 Provider 名称，不包含凭据
    pub provider: String,
    /// 与 Provider 同 origin 的能力端点
    pub endpoint: String,
    /// 语义模型身份
    pub model: String,
    /// 期望向量维度
    pub dimensions: u32,
    /// 冻结绑定代次
    pub generation: u64,
    /// 已授权且有界的输入正文
    pub text: String,
}
/// 向量响应；宿主核对 model/generation/维度/有限非零值后才发布索引
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.embed_reply", version = 1)]
pub struct EmbedReply {
    /// 返回模型身份
    pub model: String,
    /// 请求对应代次
    pub generation: u64,
    /// 组件协议使用 f64，持久索引转换后仍须校验
    pub vector: Vec<f64>,
    /// 向量输入用量；内置 HTTP 实现取 usage.prompt_tokens
    pub input_tokens: u64,
}
/// 只携带已授权候选正文的重排请求，不允许远端扩大候选集合
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.rerank_request", version = 1)]
pub struct RerankRequest {
    /// 已配置 Provider 名称
    pub provider: String,
    /// 与 Provider 同 origin 的能力端点
    pub endpoint: String,
    /// 重排模型身份
    pub model: String,
    /// 冻结绑定代次
    pub generation: u64,
    /// 有界查询文本
    pub query: String,
    /// 先按类型、范围、可见去重和权限过滤的候选
    pub documents: Vec<String>,
}
/// 返回候选索引的重排结果，输出前仍须再次核对知识修订和实时授权
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.rerank_reply", version = 1)]
pub struct RerankReply {
    /// 返回模型身份
    pub model: String,
    /// 请求对应代次
    pub generation: u64,
    /// 原 documents 内的位置顺序，不是可任意读取的知识 ID
    pub order: Vec<u32>,
    /// 重排计费用量；内置 HTTP 实现取 usage.total_tokens，沿用 input_tokens 字段
    pub input_tokens: u64,
}
