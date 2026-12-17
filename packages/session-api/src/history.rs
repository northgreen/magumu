//! 有界历史读取与持久确认的数据合同。
use crate::SourceRef;
use composition_compat::{ComponentValue, PortableValue};
use serde::{Deserialize, Serialize};

/// 历史查询所属项目与会话；授权由受管调用方实时检查。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.history_scope", version = 1)]
pub struct HistoryScope {
    /// 持久项目身份。
    pub project: String,
    /// 完整会话身份。
    pub session: u64,
}

/// 已确认的单项增量提交。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.history_receipt", version = 1)]
pub struct CommitReceipt {
    /// 调用方分配的幂等事务身份。
    pub txid: String,
    /// 提交所属域。
    pub scope: HistoryScope,
    /// 数据库确认的提交水位。
    pub durable_waterline: u64,
}

/// 由存储签发且固定持久水位的读取视图。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.history_view", version = 1)]
pub struct FrozenView {
    /// 查询所属域。
    pub scope: HistoryScope,
    /// 已确认的可见提交上界。
    pub durable_waterline: u64,
    /// 存储签发的视图身份；调用者应原样传回。
    pub binding: Vec<u8>,
}

/// 同时限制条数与编码字节的页面预算。
#[derive(
    Clone, Copy, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.history_budget", version = 1)]
pub struct PageBudget {
    /// 最大条数。
    pub items: usize,
    /// 最大载荷字节数。
    pub bytes: usize,
}

/// 目录的键集游标，绑定完整冻结视图。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.history_metadata_cursor", version = 1)]
pub struct MetadataCursor {
    /// 签发游标的视图。
    pub view: FrozenView,
    /// 已读取的最后一个 ordinal。
    pub after_ordinal: u64,
}

/// 单条消息的有界来源目录。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.history_metadata", version = 2)]
pub struct MessageMetadata {
    /// 有限展示头；旧存储缺失时由可信宿主校对稳定来源后补充。
    #[serde(default)]
    pub presentation: Option<HistoryPresentation>,
    /// 原始来源身份，包含分部和工具调用锚点。
    pub source: SourceRef,
    /// 原始消息顺序。
    pub ordinal: u64,
    /// 原文实体版本。
    pub entity_version: u64,
    /// 原文创建提交。
    pub created_at: u64,
}

/// 有界目录页；字节计量覆盖每条 metadata 的 JSON 编码。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.history_metadata_page", version = 2)]
pub struct MetadataPage {
    /// 本页条目。
    pub items: Vec<MessageMetadata>,
    /// 载荷编码字节数。
    pub bytes: usize,
    /// 后续查询游标。
    pub next: Option<MetadataCursor>,
}

/// 从指定顺序位置向前或向后读取的来源窗口。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.history_window", version = 2)]
pub struct MetadataWindow {
    /// 始终按原文顺序排列，便于窗口布局及工具组配对。
    pub items: Vec<MessageMetadata>,
    /// 元数据实际编码字节数。
    pub bytes: usize,
    /// 沿当前方向续读的排他顺序位置。
    pub continuation: Option<u64>,
}

/// 原文展示的小型头；参数、正文和附件仍由原文分页能力提供。
#[derive(
    Clone,
    Debug,
    Eq,
    PartialEq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.history_presentation", version = 1)]
pub struct HistoryPresentation {
    /// 原始消息角色。
    pub role: String,
    /// 所属执行身份。
    pub run: Option<crate::Id>,
    /// 工具结果的原始调用关联。
    pub call_id: Option<String>,
    /// 调用数量；参数只在详情中按需读取。
    pub call_count: usize,
    /// 本条消息带有结束错误。
    pub failed: bool,
}

impl HistoryPresentation {
    /// 从原文借用提取展示头，保持正文与参数原样存储。
    pub fn from_message(message: &crate::Message) -> Self {
        Self {
            role: message.role.clone(),
            run: message.run,
            call_id: message.call_id.clone(),
            call_count: message.calls.len(),
            failed: message
                .finish
                .as_ref()
                .is_some_and(|finish| finish.error().is_some()),
        }
    }
}

/// 可独立读取的原始正文表示。
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.history_body_field", version = 1)]
pub enum BodyField {
    /// 完整原始 Message 的 JSON 字节流。
    Message,
    /// 原始 content 的 UTF-8 字节流。
    Content,
}

/// 正文续读游标，绑定视图、实体、表示及块序号。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.history_body_cursor", version = 1)]
pub struct BodyCursor {
    /// 签发游标的视图。
    pub view: FrozenView,
    /// 原始消息身份。
    pub message: u64,
    /// 正文表示。
    pub field: BodyField,
    /// 下一块编号。
    pub next_chunk: u64,
}

/// 正文页；Content 的块接缝保持完整字素。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.history_body_page", version = 1)]
pub struct BodyPage {
    /// 原始字节；Message 页允许 JSON token 跨页。
    pub bytes: Vec<u8>,
    /// 后续查询游标。
    pub next: Option<BodyCursor>,
}

/// Reverse-selected Content in its original byte order.
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.history_content_page", version = 1)]
pub struct ContentPage {
    /// Original UTF-8 bytes with complete graphemes at both seams.
    pub bytes: Vec<u8>,
    /// Absolute byte offset of the first returned byte.
    pub start_byte: u64,
    /// First physical chunk. Pass this as the reverse bound when nonzero,
    /// or as `BodyCursor::next_chunk` to read forward from this position.
    pub start_chunk: u64,
    /// Existing forward cursor to resume directly after this page.
    pub next: Option<BodyCursor>,
}

/// 历史存储的明确失败类别。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.history_error", version = 1)]
pub enum HistoryError {
    /// 存储 owner 已关闭。
    Closed,
    /// 受管后台任务异常结束。
    WorkerFailed,
    /// 存储空间已满。
    StorageFull,
    /// 存储只读。
    StorageReadOnly,
    /// 数据库或存储编码损坏。
    StorageCorrupt,
    /// 数据库格式版本尚未支持。
    UnsupportedStorageVersion(i64),
    /// 文件系统或 SQLite I/O 失败。
    Io(String),
    /// SQLite 锁竞争。
    Busy,
    /// 事务身份或来源身份与旧记录冲突。
    Conflict,
    /// 请求水位尚未确认。
    NotDurable,
    /// 游标或读取视图与查询身份不匹配。
    InvalidCursor,
    /// 页面预算或构造参数无效。
    InvalidBudget,
    /// 单条元数据或单个字素超过预算。
    BudgetExceeded,
    /// 查询来源不存在。
    MissingSource,
    /// 来源在该视图中已经删除。
    SourceDeleted,
}

impl std::fmt::Display for HistoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for HistoryError {}

/// 历史存储操作结果。
pub type HistoryResult<T> = Result<T, HistoryError>;

/// Maximum number of source entries in a frozen message batch.
pub const MAX_MESSAGE_BATCH_ITEMS: usize = 128;
/// Maximum serialized message bytes in a frozen message batch.
pub const MAX_MESSAGE_BATCH_BYTES: usize = 4 * 1024 * 1024;
