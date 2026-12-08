//! 只读显示工作计数；用于实际桌面链路验证和性能观测，不参与缓存键或授权
use std::sync::atomic::{AtomicU64, Ordering};
static CONTENT: AtomicU64 = AtomicU64::new(0);
static MARKDOWN: AtomicU64 = AtomicU64::new(0);
static HIGHLIGHT: AtomicU64 = AtomicU64::new(0);
static LAYOUT: AtomicU64 = AtomicU64::new(0);
static PAINT: AtomicU64 = AtomicU64::new(0);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// 进程级单调工作计数；字段独立Relaxed读取，不构成跨字段事务快照
pub struct Snapshot {
    /// 正文/工具/详情提供者；不包含随输入提示变化的桌面状态栏
    pub content: u64,
    /// Markdown解析次数
    pub markdown: u64,
    /// 已完成的外置语法请求次数；宿主快照缓存命中排除在外。
    pub highlight: u64,
    /// 场景布局次数
    pub layout: u64,
    /// 场景单元格着色次数
    pub paint: u64,
}
/// 读取当前进程计数，不清零，不影响业务状态
pub fn snapshot() -> Snapshot {
    Snapshot {
        content: CONTENT.load(Ordering::Relaxed),
        markdown: MARKDOWN.load(Ordering::Relaxed),
        highlight: HIGHLIGHT.load(Ordering::Relaxed),
        layout: LAYOUT.load(Ordering::Relaxed),
        paint: PAINT.load(Ordering::Relaxed),
    }
}
pub(crate) fn content() {
    CONTENT.fetch_add(1, Ordering::Relaxed);
}
pub(crate) fn markdown() {
    MARKDOWN.fetch_add(1, Ordering::Relaxed);
}
pub(crate) fn highlight() {
    HIGHLIGHT.fetch_add(1, Ordering::Relaxed);
}
pub(crate) fn layout() {
    LAYOUT.fetch_add(1, Ordering::Relaxed);
}
pub(crate) fn paint() {
    PAINT.fetch_add(1, Ordering::Relaxed);
}
