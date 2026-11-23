use composition_compat::ComponentValue;
use serde::{Deserialize, Serialize};

/// 身份由宿主登记，不从目录或调用者提供的字符串推导授权
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.project", version = 1)]
#[serde(deny_unknown_fields)]
pub struct ProjectIdentity {
    pub repository: String,
    pub scope: String,
}

/// 原文由外部来源服务持有；序号和文件路径都不是主键
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.source", version = 1)]
#[serde(deny_unknown_fields)]
pub struct SourceRef {
    pub project: ProjectIdentity,
    pub session: String,
    pub message: String,
    pub part: Option<String>,
    pub call: Option<String>,
    pub revision: u64,
    pub digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.category", version = 1)]
pub enum Category {
    ProjectRules,
    Architecture,
    Constraints,
    ConfigValues,
    Naming,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.kind", version = 1)]
pub enum EntryKind {
    Memory(Category),
    Note {
        session: Option<String>,
        condition: Option<String>,
    },
    Primer {
        question: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.state", version = 1)]
pub enum EntryState {
    Active,
    Pending,
    Ready,
    Dismissed,
    Archived,
    Superseded(u64),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.verification", version = 1)]
pub enum Verification {
    Unverified,
    Verified { evidence: String },
    Stale { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.entry", version = 1)]
pub struct Entry {
    pub id: u64,
    pub revision: u64,
    pub kind: EntryKind,
    pub content: String,
    pub state: EntryState,
    pub verification: Verification,
    pub sources: Vec<SourceRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.draft", version = 1)]
pub struct Draft {
    pub kind: EntryKind,
    pub content: String,
    pub sources: Vec<SourceRef>,
}

/// 权威每次读取时复核，索引和模型响应不授予权限
pub trait SourceAuthority {
    fn permits(&self, principal: &str, source: &SourceRef) -> bool;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.error", version = 1)]
pub enum Error {
    Unsupported(String),
    Timeout { operation: String, millis: u64 },
    Storage(String),
    Invalid(String),
    Conflict,
    NotFound,
    Denied,
    DeletedSource,
    LeaseLost,
    Disabled,
    Cancelled,
    Budget,
    UnknownPrice,
    Model(String),
}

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
