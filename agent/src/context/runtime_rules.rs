//! 固定的交互公共规范；能力变化只影响工具目录，后台任务保留专用提示词。

/// 编译内嵌的公共规范，与运行目录、角色名称和角色覆盖方式无关。
pub const RUNTIME_RULES: &str = include_str!("../../prompts/runtime.md");

pub(super) fn runtime_sections() -> Vec<crate::InstructionSection> {
    vec![crate::InstructionSection {
        source: "embedded:agent/prompts/runtime.md".into(),
        digest: crate::instructions::text_digest(RUNTIME_RULES),
        text: RUNTIME_RULES.into(),
    }]
}
