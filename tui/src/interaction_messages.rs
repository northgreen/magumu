//! Named presentation messages; prompt bodies and protocol data never pass here.
pub(crate) const WHICH_KEY_TITLE: &str = "下一键";
pub(crate) const WHICH_KEY_FOOTER: &str = "Backspace 返回 · Esc 关闭 · 滚轮滚动";
pub(crate) const KEYMAP_TITLE: &str = "键位目录";
pub(crate) const KEYMAP_SEARCH: &str = "搜索";
pub(crate) const KEYMAP_ACTIVE: &str = "当前生效";
pub(crate) const KEYMAP_INACTIVE: &str = "当前上下文未启用";
pub(crate) const KEYMAP_UNBOUND: &str = "本层撤销";
pub(crate) const KEYMAP_SOURCE: &str = "来源";
pub(crate) const KEYMAP_SCOPE: &str = "作用域";
pub(crate) const KEYMAP_DETAILS: &str = "Enter 详情 · Esc 返回 · /keymap export 原始导出";
pub(crate) fn shadowed(layer: &str) -> String {
    format!("被 {layer} 覆盖")
}
pub(crate) fn group_count(count: usize) -> String {
    format!("分组 · {count} 项可用")
}
pub const KEYMAP_UNAVAILABLE: &str = "动作提供者当前不可用";
pub(crate) fn keymap_title(query: &str, count: usize) -> String {
    format!("{KEYMAP_TITLE} · {KEYMAP_SEARCH}: {query} · {count}")
}
