//! 显式会话业务错误与固定诊断分类。
use crate::*;
use serde::{Deserialize, Serialize};
/// 可持久化的明确业务错误；诊断日志仅记录 kind，不能输出可能含数据的详情
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "detail")]
pub enum Error {
    /// 应用共享计算的准入或执行失败。
    Compute(ComputeError),
    /// 凭据获取失败；固定分类隔离 argv、stdout、stderr 和密钥。
    Credential(credentials::CredentialFailure),
    /// LSP 连接、文档版本或服务器生命周期失败。
    Lsp(lsp::Failure),
    /// 当前模型或完整外部后端没有宿主任务完成能力。
    TaskCompletionUnavailable(String),
    /// 显式任务硬预算已耗尽；保留准确维度。
    TaskBudgetExceeded(TaskBudgetDimension),
    /// 当前完成协议调用被拒绝。
    TaskCompletionRejected(TaskCompletionRejection),
    /// 所选模型元数据或 Adapter 明确未声明此推理等级。
    ThinkingUnsupported {
        /// 实际模型身份。
        model: String,
        /// 被拒绝的等级，绝不自动降级。
        level: magumu_knowledge::Thinking,
    },
    /// 配置、声明或装配约束不合法
    Configuration(String),
    /// Agent 的工作区或活动目录不可用。
    WorkspaceUnavailable(WorkspaceDiagnostic),
    /// 尚无已发布模型；保留配置引导，不创建模拟成功请求。
    NoAvailableModel,
    /// required审计开始记录失败；请求尚未发送。
    NetworkAuditBeforeSend,
    /// HTTP可能已完成，required审计终态保存失败；禁止重放请求。
    NetworkAuditAfterSend,
    /// 请求的业务身份不存在
    Unknown(String),
    /// 乐观版本或预期文件内容不匹配
    Conflict {
        /// 调用者期望的值
        expected: u64,
        /// 当前权威值
        actual: u64,
    },
    /// 当前任务状态不允许该转换
    InvalidTransition(String),
    /// 实时角色、任务上限或路径权限拒绝
    PermissionDenied(String),
    /// 统一权限组件的脱敏类型化拒绝。
    PermissionRejected(permission::PermissionDenied),
    /// 工具缺失、撤销或注册代次不匹配
    ToolUnavailable(String),
    /// 输入参数未通过业务或 Schema 校验
    InvalidArguments(String),
    /// 工具输出未通过声明的 Schema
    InvalidOutput(String),
    /// 预算降级后仍不能容纳输入或摘要
    ContextBudgetExceeded,
    /// 来源身份、版本或分页条件失效。
    Recovery(crate::RecoveryError),
    /// 当前来源窗口需要按明确原因重新构造。
    SourceWindowRebuildRequired(crate::MaterializationReason),
    /// 执行取消；已发生外部副作用不由此撤销
    Cancelled,
    /// 用户插话中断当前模型请求；所属Run继续处理待发输入。
    RequestInterrupted,
    /// 群协作的成员权限、修订和投递校验失败。
    Collaboration(collaboration::Failure),
    /// 非结构化模型能力失败
    Model(String),
    /// 模型提前终止，保留部分正文但不执行工具或发布摘要
    ModelIncomplete {
        /// 归一化终止原因说明
        reason: String,
    },
    /// 真实传输失败，区别于超时和 HTTP 拒绝
    ModelTransport {
        /// 失败阶段
        phase: ModelTimeoutPhase,
    },
    /// 指定阶段超过独立时限
    ModelTimeout {
        /// 连接、响应头或响应体读取阶段
        phase: ModelTimeoutPhase,
        /// 生效的毫秒上限
        timeout_ms: u64,
    },
    /// 已耗尽的 Provider 网络尝试；仅显式故障转移策略使用此类型。
    ProviderExhausted {
        /// 按实际请求顺序保存的脱敏失败链，最多十项。
        failures: Vec<model_selection::failover::AttemptFailure>,
        /// 任意观察者 push 后置为 true，消费者拒绝也视为发布。
        published: bool,
    },
    /// 供应商 HTTP 拒绝及有界可行动详情
    ModelHttp {
        /// 原始 HTTP 状态码
        status: u16,
        /// HTTP 边缘严格解析的有界 error.code；绝不从文字推断
        #[serde(default)]
        code: Option<Box<str>>,
        /// 有界错误详情，不写诊断日志
        message: String,
        /// 有界 Retry-After 提示，仅首事件前可用于退避
        #[serde(default)]
        retry_after_ms: Option<u64>,
    },
    /// 文件访问失败，保留可操作的明确分类。
    FileAccess {
        /// 失败的访问路径。
        path: String,
        /// 路径格式、边界、缺失、权限或文件类型。
        reason: FileFailure,
    },
    /// 续页来源已变化，调用方须从第一页重新读取。
    SourceChanged {
        /// 游标绑定的来源版本。
        expected: String,
        /// 当前来源版本。
        actual: String,
    },
    /// 文件或子进程 I/O 失败
    Io(String),
    /// 写入可能已开始，调用者须检查实际状态后再决定是否重试
    PartialEffects(String),
    /// 子进程失败及有界输出
    CommandFailed {
        /// 可取得时的退出码
        code: Option<i32>,
        /// 有界标准输出
        stdout: String,
        /// 有界标准错误
        stderr: String,
        /// 输出是否达到截断上限
        truncated: bool,
    },
    /// 组件、事件或模型 wire 协议不合法
    Protocol(String),
    /// 保留知识组件的明确授权、墓碑、租约与预算错误
    Knowledge(magumu_knowledge::Error),
    /// 资源额度、低空间或观测能力拒绝，保留明确业务类型。
    Resource(resources::ResourceError),
    /// 显式语言后端的准备或执行失败
    Language {
        /// 后端身份
        backend: String,
        /// 后端提供的错误详情
        message: String,
    },
    /// Actor/进程中断，不代表外部操作可安全重放
    Interrupted,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Self::WorkspaceUnavailable(diagnostic) = self {
            return std::fmt::Display::fmt(diagnostic, f);
        }
        if let Self::NoAvailableModel = self {
            return write!(
                f,
                "NoAvailableModel：请配置Provider模型或装配模型组件；可用config models导入目录"
            );
        }
        if let Self::ModelIncomplete { reason } = self {
            return write!(
                f,
                "模型回复未完整结束（{reason}）；服务端提前终止输出，已收到的正文保留"
            );
        }
        if let Self::ModelTimeout { phase, timeout_ms } = self {
            let label = match phase {
                ModelTimeoutPhase::Connect => "连接建立",
                ModelTimeoutPhase::ResponseHeaders => "等待响应头",
                ModelTimeoutPhase::ResponseBody => "流式读取空闲",
            };
            return write!(f, "模型{label}超时（{timeout_ms} ms）");
        }
        if let Self::ModelHttp {
            status, message, ..
        } = self
        {
            return write!(f, "HTTP {status}: {message}");
        }
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}
impl Error {
    /// 诊断日志仅记录稳定类型，不序列化可能包含提示词或工具数据的错误正文
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Compute(_) => "Compute",
            Self::Credential(_) => "Credential",
            Self::Lsp(_) => "Lsp",
            Self::TaskCompletionUnavailable(_) => "TaskCompletionUnavailable",
            Self::TaskBudgetExceeded(_) => "TaskBudgetExceeded",
            Self::TaskCompletionRejected(_) => "TaskCompletionRejected",
            Self::ThinkingUnsupported { .. } => "ThinkingUnsupported",
            Self::Configuration(_) => "Configuration",
            Self::WorkspaceUnavailable(_) => "WorkspaceUnavailable",
            Self::NoAvailableModel => "NoAvailableModel",
            Self::NetworkAuditBeforeSend => "NetworkAuditBeforeSend",
            Self::NetworkAuditAfterSend => "NetworkAuditAfterSend",
            Self::Unknown(_) => "Unknown",
            Self::Conflict { .. } => "Conflict",
            Self::InvalidTransition(_) => "InvalidTransition",
            Self::PermissionDenied(_) | Self::PermissionRejected(_) => {
                "PermissionDenied"
            }
            Self::ToolUnavailable(_) => "ToolUnavailable",
            Self::InvalidArguments(_) => "InvalidArguments",
            Self::InvalidOutput(_) => "InvalidOutput",
            Self::ContextBudgetExceeded => "ContextBudgetExceeded",
            Self::Recovery(_) => "Recovery",
            Self::SourceWindowRebuildRequired(_) => {
                "SourceWindowRebuildRequired"
            }
            Self::Cancelled => "Cancelled",
            Self::RequestInterrupted => "RequestInterrupted",
            Self::Collaboration(_) => "Collaboration",
            Self::Model(_) => "Model",
            Self::ModelIncomplete { .. } => "ModelIncomplete",
            Self::ModelTransport { .. } => "ModelTransport",
            Self::ModelTimeout { .. } => "ModelTimeout",
            Self::ProviderExhausted { .. } => "ProviderExhausted",
            Self::ModelHttp { .. } => "ModelHttp",
            Self::FileAccess { .. } => "FileAccess",
            Self::SourceChanged { .. } => "SourceChanged",
            Self::Io(_) => "Io",
            Self::PartialEffects(_) => "PartialEffects",
            Self::CommandFailed { .. } => "CommandFailed",
            Self::Protocol(_) => "Protocol",
            Self::Knowledge(_) => "Knowledge",
            Self::Resource(_) => "Resource",
            Self::Language { .. } => "Language",
            Self::Interrupted => "Interrupted",
        }
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.to_string())
    }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Configuration(e.to_string())
    }
}

impl From<crate::collaboration::Failure> for Error {
    fn from(failure: crate::collaboration::Failure) -> Self {
        Self::Collaboration(failure)
    }
}

impl From<magumu_model::Failure> for Error {
    fn from(error: magumu_model::Failure) -> Self {
        use magumu_model::Failure as F;
        match error {
            F::Credential(v) => Self::Credential(v),
            F::Configuration(v) => Self::Configuration(v),
            F::NoAvailableModel => Self::NoAvailableModel,
            F::NetworkAuditBeforeSend => Self::NetworkAuditBeforeSend,
            F::NetworkAuditAfterSend => Self::NetworkAuditAfterSend,
            F::InvalidArguments(v) => Self::InvalidArguments(v),
            F::Cancelled => Self::Cancelled,
            F::Model(v) => Self::Model(v),
            F::ModelIncomplete { reason } => Self::ModelIncomplete { reason },
            F::ModelTransport { phase } => Self::ModelTransport { phase },
            F::ModelTimeout { phase, timeout_ms } => {
                Self::ModelTimeout { phase, timeout_ms }
            }
            F::HttpBodyLimit { limit } => {
                Self::Protocol(format!("HTTP body exceeds {limit} bytes"))
            }
            F::ModelHttp {
                status,
                code,
                message,
                retry_after_ms,
            } => Self::ModelHttp {
                status,
                code,
                message,
                retry_after_ms,
            },
            F::ProviderExhausted {
                failures,
                published,
            } => Self::ProviderExhausted {
                failures,
                published,
            },
            F::ThinkingUnsupported { model, level } => {
                Self::ThinkingUnsupported {
                    model,
                    level: match level {
                        magumu_model::settings::ThinkingMetadata::Off => {
                            magumu_knowledge::Thinking::Off
                        }
                        magumu_model::settings::ThinkingMetadata::Minimal => {
                            magumu_knowledge::Thinking::Minimal
                        }
                        magumu_model::settings::ThinkingMetadata::Low => {
                            magumu_knowledge::Thinking::Low
                        }
                        magumu_model::settings::ThinkingMetadata::Medium => {
                            magumu_knowledge::Thinking::Medium
                        }
                        magumu_model::settings::ThinkingMetadata::High => {
                            magumu_knowledge::Thinking::High
                        }
                    },
                }
            }
            F::Io(v) => Self::Io(v),
            F::Protocol(v) => Self::Protocol(v),
        }
    }
}

/// 目录不可用的固定分类，只描述文件系统或作用域边界。
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.workspace_failure", version = 1)]
pub enum WorkspaceFailure {
    /// 目录或其祖先不存在。
    Missing,
    /// 路径或其祖先不是目录。
    NotDirectory,
    /// 系统拒绝访问路径或仓库标记。
    PermissionDenied,
    /// 活动目录解析后位于工作区之外。
    OutsideWorkspace,
    /// 工作区与活动目录之间存在独立仓库。
    NestedRepository,
    /// 其他路径 I/O 故障。
    Io,
}

/// 产生工作区诊断的路径操作。
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.workspace_operation", version = 1)]
pub enum WorkspaceOperation {
    /// 解析并校验 Agent 的工作区目录。
    OpenWorkspace,
    /// 解析并校验 Agent 的活动目录及其归属。
    OpenActiveDirectory,
    /// 查找 Git 或 JJ 的仓库边界。
    FindRepositoryBoundary,
    /// 读取工作区内的项目指令。
    ReadProjectInstructions,
}

/// 工作区不可用的操作、展示路径与原因。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.workspace_diagnostic", version = 1)]
pub struct WorkspaceDiagnostic {
    /// 故障路径的展示值。
    pub path: String,
    /// 路径不可用的固定原因。
    pub reason: WorkspaceFailure,
    /// 产生诊断的操作。
    pub operation: WorkspaceOperation,
}

impl std::fmt::Display for WorkspaceDiagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let operation = match self.operation {
            WorkspaceOperation::OpenWorkspace => "打开工作区目录",
            WorkspaceOperation::OpenActiveDirectory => "检查活动目录",
            WorkspaceOperation::FindRepositoryBoundary => "检查仓库边界",
            WorkspaceOperation::ReadProjectInstructions => "读取项目指令",
        };
        let (reason, remedy) = match self.reason {
            WorkspaceFailure::Missing => ("路径不存在", "请恢复原目录"),
            WorkspaceFailure::NotDirectory => {
                ("路径不是目录", "请将原路径恢复为目录")
            }
            WorkspaceFailure::PermissionDenied => {
                ("访问权限不足", "请恢复当前用户对该路径的访问权限")
            }
            WorkspaceFailure::OutsideWorkspace => {
                ("活动目录越过工作区边界", "请将活动目录恢复到工作区内")
            }
            WorkspaceFailure::NestedRepository => {
                ("发现嵌套仓库", "请选择当前工作区内同一仓库的活动目录")
            }
            WorkspaceFailure::Io => {
                ("路径读写异常", "请检查文件系统并恢复原路径的访问")
            }
        };
        write!(
            f,
            "{operation}失败（{path:?}）：{reason}。{remedy}。",
            path = self.path
        )
    }
}
