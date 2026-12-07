//! 交互文案的稳定消息身份；协议数据和提示词正文保持原样。
pub(crate) const WHICH_KEY_TITLE: &str = "which-key-title";
pub(crate) const WHICH_KEY_FOOTER: &str = "which-key-footer";
pub(crate) const KEYMAP_TITLE: &str = "keymap-title";
pub(crate) const KEYMAP_SEARCH: &str = "search-hint";
pub(crate) const KEYMAP_ACTIVE: &str = "keymap-active";
pub(crate) const KEYMAP_INACTIVE: &str = "keymap-inactive";
pub(crate) const KEYMAP_UNBOUND: &str = "keymap-unbound";
pub(crate) const KEYMAP_SOURCE: &str = "key-source";
pub(crate) const KEYMAP_SCOPE: &str = "key-scope";
pub(crate) const KEYMAP_DETAILS: &str = "keymap-details";
pub(crate) fn shadowed(
    view: &crate::localization::View,
    layer: &str,
) -> String {
    view.fields("keymap-shadowed", [("layer", layer.into())])
}
pub(crate) fn group_count(
    view: &crate::localization::View,
    count: usize,
) -> String {
    view.fields("which-key-group", [("count", count.to_string())])
}
pub(crate) const KEYMAP_UNAVAILABLE: &str = "keymap-unavailable";
pub(crate) fn keymap_title(
    view: &crate::localization::View,
    query: &str,
    count: usize,
) -> String {
    view.fields(
        "keymap-heading",
        [("query", query.into()), ("count", count.to_string())],
    )
}
