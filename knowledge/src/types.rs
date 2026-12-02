//! 项目、证据和知识的版本化值契约；身份本身不授予读取权限
//!
//! 宿主的 SourceAuthority 是实时授权权威，SQLite 墓碑另行阻止来源复活
use composition_compat::ComponentValue;
use serde::{Deserialize, Serialize};

/// 身份由宿主登记，不从目录或调用者提供的字符串推导授权
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    ComponentValue,
)]
#[component_value(name = "knowledge.project", version = 1)]
#[serde(deny_unknown_fields)]
pub struct ProjectIdentity {
    /// 宿主登记的仓库身份，不要求是文件路径
    pub repository: String,
    /// 同一仓库内隔离知识的授权域
    pub scope: String,
}

/// 原文由外部来源服务持有；序号和文件路径都不是主键
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    ComponentValue,
)]
#[component_value(name = "knowledge.source", version = 1)]
#[serde(deny_unknown_fields)]
pub struct SourceRef {
    /// 来源所属的持久项目身份
    pub project: ProjectIdentity,
    /// 原文服务分配的会话身份；Git 档案使用独立命名空间
    pub session: String,
    /// 稳定消息身份，不是当前投影的 ordinal
    pub message: String,
    /// 可选消息分部身份
    pub part: Option<String>,
    /// 可选工具调用身份
    pub call: Option<String>,
    /// 本次引用冻结的来源修订
    pub revision: u64,
    /// 由原文权威提供、用于检测内容变更的摘要值
    pub digest: String,
}

/// 持久事实的用途分类，不参与授予来源权限
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue,
)]
#[component_value(name = "knowledge.category", version = 1)]
pub enum Category {
    /// 项目工作规则
    ProjectRules,
    /// 架构与职责关系
    Architecture,
    /// 已确认的限制
    Constraints,
    /// 配置值及其含义
    ConfigValues,
    /// 名称约定
    Naming,
}

/// 区分持久事实、待办意图与可复用问答
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue,
)]
#[component_value(name = "knowledge.kind", version = 1)]
pub enum EntryKind {
    /// 按用途分类的持久事实
    Memory(Category),
    /// 可按会话隔离、由外部条件唤醒的意图
    Note {
        /// 宿主建立的 note 作用域，None 表示未绑定
        session: Option<String>,
        /// 可解析的外部条件；Some 对应初始 Pending 状态
        condition: Option<String>,
    },
    /// 以问题索引的可复用答案
    Primer {
        /// 问题正文，答案保存在 Entry.content
        question: String,
    },
}

#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue,
)]
#[component_value(name = "knowledge.state", version = 1)]
/// 当前发布状态；归档、结束及被合并条目不进入普通检索
pub enum EntryState {
    /// 可检索的普通事实或无条件意图
    Active,
    /// 等待外部条件成立
    Pending,
    /// 条件已验证，等待用户处理
    Ready,
    /// 意图已结束
    Dismissed,
    /// 事实已退出活跃检索
    Archived,
    /// 事实已被指定 ID 的合并条目取代
    Superseded(u64),
}

/// 验证证据的状态；Verified 不替代实时来源授权
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue,
)]
#[component_value(name = "knowledge.verification", version = 1)]
pub enum Verification {
    /// 尚未通过维护验证
    Unverified,
    /// 保留验证器提供的证据
    Verified {
        /// 本次验证的证据说明
        evidence: String,
    },
    /// 来源或事实已不适用
    Stale {
        /// 失效原因
        reason: String,
    },
}

/// 带 CAS 修订与来源证据的持久条目
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue,
)]
#[component_value(name = "knowledge.entry", version = 2)]
pub struct Entry {
    /// 知识首次发布的UTC毫秒；旧记录未知，不以重新读取时间回填。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_at_ms: Option<u64>,
    /// 项目库内的稳定 ID
    pub id: u64,
    /// 每次发布递增，更新方必须提供预期值
    pub revision: u64,
    /// 事实、意图或问答类型
    pub kind: EntryKind,
    /// 知识正文，不是来源全文的权限凭据
    pub content: String,
    /// 当前检索和生命周期状态
    pub state: EntryState,
    /// 当前证据验证状态
    pub verification: Verification,
    /// 发布时绑定的实际输入来源
    pub sources: Vec<SourceRef>,
}

/// 尚未分配 ID/revision 的写入候选；由 Store 校验后发布
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue,
)]
#[component_value(name = "knowledge.draft", version = 1)]
pub struct Draft {
    /// 候选类型，更新时不能跨类型转换
    pub kind: EntryKind,
    /// 非空 UTF-8 正文，最多 262144 字节
    pub content: String,
    /// 至少一个、最多 256 个可授权证据
    pub sources: Vec<SourceRef>,
}

/// 权威每次读取时复核，索引和模型响应不授予权限
pub trait SourceAuthority {
    /// 同步复核 principal 对精确来源的权限；false 不得读取正文
    ///
    /// 实现应核对身份、存在性、revision 和 digest，不缓存旧角色授权
    fn permits(&self, principal: &str, source: &SourceRef) -> bool;
}

/// 保留存储、授权、租约、预算和取消边界的业务错误
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "knowledge.error", version = 1)]
pub enum Error {
    /// 当前实现不支持请求的能力
    Unsupported(String),
    /// 外部操作超过其独立时限
    Timeout {
        /// 操作标识
        operation: String,
        /// 生效的毫秒时限
        millis: u64,
    },
    /// SQLite 或持久化失败，内容可能包含内部诊断
    Storage(String),
    /// 参数、序列化值或配置不合法
    Invalid(String),
    /// 预期修订或不可变来源已不匹配
    Conflict,
    /// 条目或原文不存在
    NotFound,
    /// 项目或实时主体权限不允许访问
    Denied,
    /// 来源或依赖已有不可撤销的逻辑删除墓碑
    DeletedSource,
    /// 维护租约已失效或被接管
    LeaseLost,
    /// 维护总开关或工作项关闭
    Disabled,
    /// 调用被取消；不得继续发布候选
    Cancelled,
    /// token、微货币或表示范围超出额度
    Budget,
    /// 配置了货币额度但没有可用报价
    UnknownPrice,
    /// 外部模型调用或响应失败
    Model(String),
}

/// 知识业务结果；组件传输错误仍由外层 compat::Result 表达
pub type Result<T> = std::result::Result<T, Error>;

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}
impl Error {
    /// 可见诊断只输出固定分类，不包含SQL、模型正文或来源文本。
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Unsupported(_) => "Unsupported",
            Self::Timeout { .. } => "Timeout",
            Self::Storage(_) => "Storage",
            Self::Invalid(_) => "Invalid",
            Self::Conflict => "Conflict",
            Self::NotFound => "NotFound",
            Self::Denied => "Denied",
            Self::DeletedSource => "DeletedSource",
            Self::LeaseLost => "LeaseLost",
            Self::Disabled => "Disabled",
            Self::Cancelled => "Cancelled",
            Self::Budget => "Budget",
            Self::UnknownPrice => "UnknownPrice",
            Self::Model(_) => "Model",
        }
    }
}
impl From<rusqlite::Error> for Error {
    fn from(value: rusqlite::Error) -> Self {
        Self::Storage(value.to_string())
    }
}
impl From<serde_json::Error> for Error {
    fn from(value: serde_json::Error) -> Self {
        Self::Invalid(value.to_string())
    }
}
