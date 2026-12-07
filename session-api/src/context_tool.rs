//! 可信用户选择的上下文工具身份。
/// 已注册的上下文工具。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextTool {
    /// 事实读写。
    Memory,
    /// 意图与撤销。
    Note,
    /// 已授权检索。
    Search,
    /// 来源分页恢复。
    Expand,
    /// 投影回收请求。
    Reduce,
}
impl ContextTool {
    /// 精确工具名。
    pub fn name(self) -> &'static str {
        match self {
            Self::Memory => "ctx_memory",
            Self::Note => "ctx_note",
            Self::Search => "ctx_search",
            Self::Expand => "ctx_expand",
            Self::Reduce => "ctx_reduce",
        }
    }
}
