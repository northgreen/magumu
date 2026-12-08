//! 审计协议只接受有界元数据，HTTP载荷及凭据没有入口。
use composition_compat::{ComponentValue, PortableValue};
use serde::{Deserialize, Serialize};

/// 宿主选择的写入失败策略。
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    Deserialize,
    Serialize,
    schemars::JsonSchema,
    ComponentValue,
    PortableValue,
    PartialEq,
    Eq,
)]
#[serde(rename_all = "snake_case")]
#[component_value(name = "model.network.audit_mode", version = 1)]
pub enum Mode {
    /// 继续业务请求，同时累计可查询的缺口。
    #[default]
    BestEffort,
    /// 开始记录持久化失败时，拒绝发送业务请求。
    Required,
}

/// 仅允许固定分类；原始错误、URL和正文禁止进入此类型。
#[derive(
    Clone,
    Copy,
    Debug,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
    PartialEq,
    Eq,
)]
#[component_value(name = "model.network.audit_failure", version = 1)]
pub enum Failure {
    /// 存储访问、刷新或持久化失败。
    Storage,
    /// 有界在途表或存储容量耗尽。
    Capacity,
    /// 输入元数据超过界限。
    InvalidMetadata,
    /// 请求记录不存在或已经结束。
    Stale,
}

/// 一次实际传输的用途，后续MCP/OAuth复用相同记录入口。
#[derive(
    Clone,
    Copy,
    Debug,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
    PartialEq,
    Eq,
)]
#[component_value(name = "model.network.audit_purpose", version = 1)]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    /// Chat Completions请求。
    Chat,
    /// Responses请求。
    Responses,
    /// 模型目录发现的一页。
    Discovery,
    /// 向量请求。
    Embedding,
    /// 候选重排请求。
    Rerank,
    /// 由受管MCP客户端登记的HTTP请求。
    Mcp,
    /// 由受管认证客户端登记的HTTP请求。
    #[serde(rename = "oauth")]
    OAuth,
}

/// 领域自定义主体；标签与ID仅携带有界标量。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[serde(deny_unknown_fields)]
#[component_value(name = "model.audit_tagged_id", version = 1)]
pub struct TaggedId {
    /// 主体类别标签，须为 1..=64 字节的 ASCII 字母、数字、下划线、连字符或点。
    pub tag: String,
    /// 调用方提供的主体身份，审计边界要求非空、最多 256 字节且无控制字符与已知凭据。
    pub id: String,
}

/// 明确的逻辑关联；缺少来源时保留None，禁止从正文推导身份。
#[derive(
    Clone,
    Debug,
    Default,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "model.audit_link", version = 2)]
pub struct AuditLink {
    /// 当前会话轮次、显式任务或内部子主体。
    #[serde(default)]
    pub subject: Option<TaggedId>,
    /// 项目稳定身份。
    pub project: Option<String>,
    /// agent身份。
    pub agent: Option<u64>,
    /// task身份。
    pub task: Option<u64>,
    /// run身份。
    pub run: Option<u64>,
    /// session身份。
    pub session: Option<u64>,
    /// 逻辑请求身份，重试沿用。
    pub request: Option<u64>,
    /// 从1开始的传输尝试序号。
    pub attempt: u32,
}
impl AuditLink {
    /// 哈希项目身份，避免项目路径及本地用户名进入记录。
    pub fn project(id: &str) -> Self {
        use sha2::{Digest, Sha256};
        Self {
            project: Some(format!("{:x}", Sha256::digest(id.as_bytes()))),
            ..Self::default()
        }
    }
}

/// 开始元数据；route只收录固定协议标签，不收URL或头。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "model.network.audit_start", version = 1)]
pub struct Start {
    /// 用途。
    pub purpose: Purpose,
    /// HTTPS或HTTP；未知协议拒绝。
    pub route: String,
    /// 调用方提供的可靠关联。
    pub correlation: AuditLink,
    /// 已编码的应用层请求字节数；未知保留None。
    pub sent_bytes: Option<u64>,
}

/// 明确传输终态。
#[derive(
    Clone,
    Copy,
    Debug,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
    PartialEq,
    Eq,
)]
#[component_value(name = "model.network.audit_outcome", version = 1)]
pub enum Outcome {
    /// 协议终态已验证。
    Completed,
    /// HTTP状态拒绝。
    HttpRejected,
    /// 真实传输错误。
    Transport,
    /// 分阶段超时。
    Timeout,
    /// 调用取消。
    Cancelled,
    /// 上层协议校验失败。
    Protocol,
    /// 接受调用后作用域关闭，未收到显式终态。
    Interrupted,
}

/// 应用层响应计数与固定阶段标签。
#[derive(
    Clone,
    Debug,
    Default,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "model.network.audit_progress", version = 2)]
pub struct Progress {
    /// 已调用真实HTTP发送入口；尚未连接成功也可为true。
    #[serde(default)]
    pub send_invoked: bool,
    /// 应用层编码请求字节数，不含HTTP头及framing。
    #[serde(default)]
    pub sent_bytes: Option<u64>,
    /// HTTP状态码。
    pub status: Option<u16>,
    /// 已消费响应字节数；SDK隐藏原字节时为None，禁止伪造零值。
    pub received_bytes: Option<u64>,
    /// 已消费HTTP块数量；SDK只提供解析事件时为None。
    pub chunks: Option<u64>,
    /// 固定阶段标签：response_headers或response_body。
    pub phase: String,
}

/// 有界、可分页检视的完整元数据记录。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "model.network.audit_record", version = 1)]
pub struct Record {
    /// 此审计实例中的单调身份。
    pub id: u64,
    /// UTC开始时间。
    pub started_ms: u64,
    /// UTC终止时间；None为仍在途。
    pub finished_ms: Option<u64>,
    /// 开始时冻结的关联。
    pub start: Start,
    /// 传输结果。
    pub outcome: Option<Outcome>,
    /// 可观察进度。
    pub progress: Progress,
    /// 审计保存存在缺口。
    pub gap: bool,
    /// Provider失败后的重试判定，独立于HTTP终态。
    #[serde(default)]
    pub retry: Option<RetryDecision>,
    /// 安全内容投影的块数。
    #[serde(default)]
    pub body_parts: u32,
    /// 已保留投影字节数。
    #[serde(default)]
    pub body_bytes: u64,
    /// 内容拒绝/超限/坏帧或保存失败。
    #[serde(default)]
    pub content_gap: bool,
}
/// 每次失败的重放边界及退避，不保存可包含秘密的规则文本。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "model.network.audit_retry", version = 1)]
pub struct RetryDecision {
    /// 是否准备下一次尝试；后续费用准入仍可能拒绝。
    pub scheduled: bool,
    /// 是否已经发布首事件。
    pub published: bool,
    /// 选定退避毫秒数；未调度为零。
    pub delay_ms: u64,
}

/// 最多100条记录与全局缺口计数。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "model.network.audit_page", version = 1)]
pub struct Page {
    /// 按身份升序。
    pub records: Vec<Record>,
    /// 下一页after游标。
    pub next: Option<u64>,
    /// 无法保存的事件数量。
    pub gaps: u64,
    /// 当前保留窗口前已淘汰的记录数。
    pub evicted: u64,
}
