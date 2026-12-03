//! 进度只是有界展示前缀；最终完整工具输出仍由ToolResult独立提交。
/// 返回真正进入权威展示副本的增量；容量耗尽后没有新业务事实可发布。
pub(super) fn append(progress: &mut String, text: String) -> Option<String> {
    let remaining = 8192usize.saturating_sub(progress.len());
    if remaining == 0 || text.is_empty() {
        return None;
    }
    let accepted = text.chars().take(remaining).collect::<String>();
    progress.push_str(&accepted);
    Some(accepted)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saturated_progress_produces_no_repeated_snapshot_invalidation() {
        let mut progress = String::new();
        let first = "a".repeat(8190);
        assert_eq!(append(&mut progress, first.clone()), Some(first));
        assert_eq!(append(&mut progress, "tail".into()), Some("ta".into()));
        assert_eq!(progress.len(), 8192);
        for _ in 0..1500 {
            assert!(append(&mut progress, "unchanged".into()).is_none());
        }
        assert_eq!(progress, "a".repeat(8190) + "ta");
    }
    #[test]
    fn unicode_prefix_retains_existing_character_boundary_behavior() {
        let mut progress = "a".repeat(8190);
        assert_eq!(append(&mut progress, "中文尾".into()), Some("中文".into()));
        assert!(progress.ends_with("中文"));
        assert!(append(&mut progress, "tail".into()).is_none());
    }
}
