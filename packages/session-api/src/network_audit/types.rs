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
#[component_value(name = "network.audit_mode", version = 1)]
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
#[component_value(name = "network.audit_failure", version = 1)]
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
#[component_value(name = "network.audit_purpose", version = 1)]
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

/// 明确的逻辑关联；缺少来源时保留None，禁止从正文推导身份。
#[derive(
    Clone, Debug, Default, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "network.audit_correlation", version = 2)]
pub struct Correlation {
    /// 真实执行主体。
    #[serde(default)]
    pub subject: Option<crate::ExecutionSubject>,
    /// 项目身份。
    pub project: Option<String>,
    /// Agent身份。
    pub agent: Option<u64>,
    /// Task身份。
    pub task: Option<u64>,
    /// Run身份。
    pub run: Option<u64>,
    /// 会话身份。
    pub session: Option<u64>,
    /// 逻辑请求身份。
    pub request: Option<u64>,
    /// 传输尝试序号。
    pub attempt: u32,
}
pub trait CorrelationExt {
    fn project(id: &str) -> Self;
}
impl CorrelationExt for Correlation {
    /// 哈希项目身份，避免项目路径及本地用户名进入记录。
    fn project(id: &str) -> Self {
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
#[component_value(name = "network.audit_start", version = 1)]
pub struct Start {
    /// 用途。
    pub purpose: Purpose,
    /// HTTPS或HTTP；未知协议拒绝。
    pub route: String,
    /// 调用方提供的可靠关联。
    pub correlation: Correlation,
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
#[component_value(name = "network.audit_outcome", version = 1)]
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
    Clone, Debug, Default, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "network.audit_progress", version = 2)]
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
#[component_value(name = "network.audit_record", version = 1)]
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
#[component_value(name = "network.audit_retry", version = 1)]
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
#[component_value(name = "network.audit_page", version = 1)]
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

macro_rules! enum_conversion {
    ($local:ty, $neutral:ty, $($variant:ident),+ $(,)?) => {
        impl From<$local> for $neutral {
            fn from(value: $local) -> Self {
                match value { $(<$local>::$variant => Self::$variant,)+ }
            }
        }
        impl From<$neutral> for $local {
            fn from(value: $neutral) -> Self {
                match value { $(<$neutral>::$variant => Self::$variant,)+ }
            }
        }
    };
}
enum_conversion!(Mode, super::neutral::Mode, BestEffort, Required);
enum_conversion!(
    Failure,
    super::neutral::Failure,
    Storage,
    Capacity,
    InvalidMetadata,
    Stale
);
enum_conversion!(
    Purpose,
    super::neutral::Purpose,
    Chat,
    Responses,
    Discovery,
    Embedding,
    Rerank,
    Mcp,
    OAuth
);
enum_conversion!(
    Outcome,
    super::neutral::Outcome,
    Completed,
    HttpRejected,
    Transport,
    Timeout,
    Cancelled,
    Protocol,
    Interrupted
);
enum_conversion!(
    super::CaptureMode,
    super::neutral::CaptureMode,
    Structure,
    Body
);
enum_conversion!(
    super::Direction,
    super::neutral::Direction,
    Request,
    Response
);

macro_rules! fields_conversion {
    ($local:ty, $neutral:ty, $($field:ident),+ $(,)?) => {
        impl From<$local> for $neutral {
            fn from(value: $local) -> Self {
                Self { $($field: value.$field.into(),)+ }
            }
        }
        impl From<$neutral> for $local {
            fn from(value: $neutral) -> Self {
                Self { $($field: value.$field.into(),)+ }
            }
        }
    };
}
fields_conversion!(
    Progress,
    super::neutral::Progress,
    send_invoked,
    sent_bytes,
    status,
    received_bytes,
    chunks,
    phase
);
fields_conversion!(
    RetryDecision,
    super::neutral::RetryDecision,
    scheduled,
    published,
    delay_ms
);
fields_conversion!(
    super::BodyPart,
    super::neutral::BodyPart,
    mode,
    index,
    direction,
    json
);

macro_rules! projection {
    ($local:ty, $neutral:ty) => {
        impl super::Project<$neutral> for $local {
            fn project(self) -> $neutral {
                self.into()
            }
        }
        impl super::Project<$local> for $neutral {
            fn project(self) -> $local {
                self.into()
            }
        }
    };
}
projection!(Mode, super::neutral::Mode);
projection!(Failure, super::neutral::Failure);
projection!(Purpose, super::neutral::Purpose);
projection!(Outcome, super::neutral::Outcome);
projection!(Progress, super::neutral::Progress);
projection!(RetryDecision, super::neutral::RetryDecision);
projection!(super::CaptureMode, super::neutral::CaptureMode);
projection!(super::CaptureSettings, super::neutral::CaptureSettings);
projection!(super::Direction, super::neutral::Direction);
projection!(super::BodyPart, super::neutral::BodyPart);

impl From<Correlation> for super::neutral::AuditLink {
    fn from(value: Correlation) -> Self {
        let subject = value.subject.map(|subject| {
            let (tag, id) = match subject {
                crate::ExecutionSubject::ConversationTurn(id) => {
                    ("ConversationTurn", id)
                }
                crate::ExecutionSubject::Task(id) => ("Task", id),
                crate::ExecutionSubject::Subagent(id) => ("Subagent", id),
            };
            super::neutral::TaggedId {
                tag: tag.into(),
                id: id.to_string(),
            }
        });
        Self {
            subject,
            project: value.project,
            agent: value.agent,
            task: value.task,
            run: value.run,
            session: value.session,
            request: value.request,
            attempt: value.attempt,
        }
    }
}
impl TryFrom<super::neutral::AuditLink> for Correlation {
    type Error = composition_compat::Error;
    fn try_from(value: super::neutral::AuditLink) -> Result<Self, Self::Error> {
        super::old_link(value)
    }
}
impl From<Start> for super::neutral::Start {
    fn from(value: Start) -> Self {
        Self {
            purpose: value.purpose.into(),
            route: value.route,
            correlation: value.correlation.into(),
            sent_bytes: value.sent_bytes,
        }
    }
}
impl TryFrom<super::neutral::Start> for Start {
    type Error = composition_compat::Error;
    fn try_from(value: super::neutral::Start) -> Result<Self, Self::Error> {
        Ok(Self {
            purpose: value.purpose.into(),
            route: value.route,
            correlation: value.correlation.try_into()?,
            sent_bytes: value.sent_bytes,
        })
    }
}
impl From<Record> for super::neutral::Record {
    fn from(value: Record) -> Self {
        Self {
            id: value.id,
            started_ms: value.started_ms,
            finished_ms: value.finished_ms,
            start: value.start.into(),
            outcome: value.outcome.map(Into::into),
            progress: value.progress.into(),
            gap: value.gap,
            retry: value.retry.map(Into::into),
            body_parts: value.body_parts,
            body_bytes: value.body_bytes,
            content_gap: value.content_gap,
        }
    }
}
impl TryFrom<super::neutral::Record> for Record {
    type Error = composition_compat::Error;
    fn try_from(value: super::neutral::Record) -> Result<Self, Self::Error> {
        Ok(Self {
            id: value.id,
            started_ms: value.started_ms,
            finished_ms: value.finished_ms,
            start: value.start.try_into()?,
            outcome: value.outcome.map(Into::into),
            progress: value.progress.into(),
            gap: value.gap,
            retry: value.retry.map(Into::into),
            body_parts: value.body_parts,
            body_bytes: value.body_bytes,
            content_gap: value.content_gap,
        })
    }
}
impl From<Page> for super::neutral::Page {
    fn from(value: Page) -> Self {
        Self {
            records: value.records.into_iter().map(Into::into).collect(),
            next: value.next,
            gaps: value.gaps,
            evicted: value.evicted,
        }
    }
}
impl TryFrom<super::neutral::Page> for Page {
    type Error = composition_compat::Error;
    fn try_from(value: super::neutral::Page) -> Result<Self, Self::Error> {
        Ok(Self {
            records: value
                .records
                .into_iter()
                .map(TryInto::try_into)
                .collect::<Result<_, _>>()?,
            next: value.next,
            gaps: value.gaps,
            evicted: value.evicted,
        })
    }
}

#[cfg(test)]
mod conversion_tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn page_roundtrip_preserves_business_subjects_cursors_and_gaps(
            ids in prop::collection::vec(any::<u64>(), 0..16),
            next in prop::option::of(any::<u64>()),
            gaps in any::<u64>(),
            evicted in any::<u64>(),
            gap in any::<bool>(),
            content_gap in any::<bool>(),
            bytes in any::<u64>(),
        ) {
            let records = ids.into_iter().enumerate().map(|(index, id)| Record {
                id,
                started_ms: id,
                finished_ms: Some(id),
                start: Start {
                    purpose: Purpose::OAuth,
                    route: "https".into(),
                    correlation: Correlation {
                        subject: Some(match index % 3 {
                            0 => crate::ExecutionSubject::ConversationTurn(id),
                            1 => crate::ExecutionSubject::Task(id),
                            _ => crate::ExecutionSubject::Subagent(id),
                        }),
                        project: Some("project".into()),
                        agent: Some(id),
                        task: Some(id),
                        run: Some(id),
                        session: Some(id),
                        request: Some(id),
                        attempt: index as u32 + 1,
                    },
                    sent_bytes: Some(bytes),
                },
                outcome: Some(Outcome::Interrupted),
                progress: Progress {
                    send_invoked: true,
                    sent_bytes: Some(bytes),
                    status: Some(503),
                    received_bytes: Some(bytes),
                    chunks: Some(id),
                    phase: "response_body".into(),
                },
                gap,
                retry: Some(RetryDecision { scheduled: true, published: false, delay_ms: id }),
                body_parts: index as u32,
                body_bytes: bytes,
                content_gap,
            }).collect();
            let page = Page { records, next, gaps, evicted };
            let expected = serde_json::to_value(&page).unwrap();
            let neutral: super::super::neutral::Page = page.into();
            let restored = Page::try_from(neutral).unwrap();
            prop_assert_eq!(serde_json::to_value(restored).unwrap(), expected);
        }

        #[test]
        fn settings_roundtrip_preserves_schema_defaults_and_validation(
            max_records in 0u32..5000,
            retention_ms in 0u64..700_000_000,
            required in any::<bool>(),
        ) {
            let settings = super::super::Settings {
                max_records,
                retention_ms,
                mode: if required { Mode::Required } else { Mode::BestEffort },
                ..Default::default()
            };
            let neutral: super::super::neutral::Settings = settings.clone().into();
            prop_assert_eq!(settings.validate().is_ok(), neutral.validate().is_ok());
            let restored = super::super::Settings::from(neutral);
            prop_assert_eq!(serde_json::to_value(settings).unwrap(), serde_json::to_value(restored).unwrap());
        }
    }

    #[test]
    fn malformed_subjects_keep_explicit_error_classification() {
        for (tag, id, expected) in [
            ("Task", "invalid", "audit subject id"),
            ("Unknown", "1", "audit subject tag"),
        ] {
            let link = super::super::neutral::AuditLink {
                subject: Some(super::super::neutral::TaggedId {
                    tag: tag.into(),
                    id: id.into(),
                }),
                ..Default::default()
            };
            assert!(
                matches!(Correlation::try_from(link), Err(composition_compat::Error::ValueType(actual)) if actual == expected)
            );
        }
    }

    #[test]
    fn enum_conversions_cover_all_wire_variants() {
        macro_rules! roundtrip {
            ($local:ty, $neutral:ty, $($variant:ident),+ $(,)?) => {
                $(let value = <$local>::$variant;
                let neutral: $neutral = value.into();
                let restored = <$local>::from(neutral);
                assert_eq!(serde_json::to_value(value).unwrap(), serde_json::to_value(restored).unwrap());)+
            };
        }
        roundtrip!(Mode, super::super::neutral::Mode, BestEffort, Required);
        roundtrip!(
            Failure,
            super::super::neutral::Failure,
            Storage,
            Capacity,
            InvalidMetadata,
            Stale
        );
        roundtrip!(
            Purpose,
            super::super::neutral::Purpose,
            Chat,
            Responses,
            Discovery,
            Embedding,
            Rerank,
            Mcp,
            OAuth
        );
        roundtrip!(
            Outcome,
            super::super::neutral::Outcome,
            Completed,
            HttpRejected,
            Transport,
            Timeout,
            Cancelled,
            Protocol,
            Interrupted
        );
        roundtrip!(
            super::super::CaptureMode,
            super::super::neutral::CaptureMode,
            Structure,
            Body
        );
        roundtrip!(
            super::super::Direction,
            super::super::neutral::Direction,
            Request,
            Response
        );
    }
}
