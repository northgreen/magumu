use super::Job;
use magumu_session_api::history::HistoryError;

/// 独立计费的缓存区域。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Area {
    /// 来源目录及窗口控制数据。
    Metadata,
    /// 当前正文片段。
    Body,
}

/// 宿主显式选择的容量；本部件没有隐式默认额度。
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// 目录、视图、任务控制数据及目录在途预留的总字节上限。
    pub metadata_bytes: usize,
    /// 正文页及正文在途预留的总字节上限。
    pub body_bytes: usize,
    /// 同时获准执行的 Job 数量上限。
    pub max_inflight: usize,
}

impl Limits {
    pub(super) fn check(self) -> Result<(), Error> {
        if self.metadata_bytes == 0
            || self.body_bytes == 0
            || self.max_inflight == 0
        {
            return Err(Error::InvalidLimits);
        }
        Ok(())
    }

    pub(super) fn bytes(self, area: Area) -> usize {
        match area {
            Area::Metadata => self.metadata_bytes,
            Area::Body => self.body_bytes,
        }
    }
}

/// 代次内唯一的缓存页或等待票据。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageId {
    pub(super) generation: u64,
    pub(super) sequence: u64,
}

/// 请求就绪或等待；重复请求共享票据，只有首次返回可执行 Job。
#[derive(Debug)]
pub enum RequestState {
    /// 页面已缓存，可借用其目录或正文。
    Ready(PageId),
    /// UI 可保留旧帧；控制器仅调度 Some 中的 Job。
    Pending {
        /// 用于等待状态和可见页固定的票据。
        id: PageId,
        /// 首次准入的纯数据工作项。
        job: Option<Box<Job>>,
    },
}

/// 完成结果的缓存处理状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Completed {
    /// 已接纳该页，可继续准备局部布局。
    Ready(PageId),
    /// 原绑定或代次已退休，结果在 complete 内释放。
    Stale,
}

/// 缓存容量及任务计数，供宿主显示等待与资源反馈。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// 目录实际容量与在途预留合计。
    pub metadata_bytes: usize,
    /// 正文实际容量与在途预留合计。
    pub body_bytes: usize,
    /// 已准入且尚未完成的工作数量。
    pub inflight: usize,
    /// 当前目录页数量。
    pub metadata_pages: usize,
    /// 当前正文片段页数量。
    pub body_pages: usize,
}

/// 保留历史服务错误类别和缓存准入失败原因。
#[derive(Debug)]
pub enum Error {
    /// 容量或并发配置包含零值。
    InvalidLimits,
    /// PageBudget 包含零值或运算溢出。
    InvalidBudget,
    /// 正文游标与当前视图或消息不匹配。
    InvalidPosition,
    /// Content 字节偏移相加超出 u64 可表示范围。
    OffsetOverflow,
    /// 返回的页面内容、顺序或续读位置违反读取合同。
    InvalidPage,
    /// 容量需要逐出可见页，当前请求被拒绝。
    PinnedLimit {
        /// 超额区域。
        area: Area,
        /// 已固定页、在途预留与本次申请的合计。
        required: usize,
        /// 该区域总额度。
        limit: usize,
    },
    /// 页面或预留超过当前区域的总额度。
    BudgetExceeded {
        /// 超额区域。
        area: Area,
        /// 最少需要的字节数。
        required: usize,
        /// 该区域总额度。
        limit: usize,
    },
    /// 同时执行数量已达 max_inflight。
    InflightLimit,
    /// 页已逐出、取消或属于其他窗口代次。
    MissingPage,
    /// 窗口缓存已关闭。
    Retired,
    /// 代次或票据空间耗尽。
    GenerationExhausted,
    /// 保留存储服务的明确失败类别。
    History(HistoryError),
    /// 受管客户端的传输或应用作用域失败。
    Transport(magumu_session_api::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::History(error) => Some(error),
            Self::Transport(error) => Some(error),
            _ => None,
        }
    }
}
