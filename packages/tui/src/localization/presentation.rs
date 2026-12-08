//! 业务身份到消息身份的显示投影；解析、匹配与执行继续使用原目录。
use super::View;

impl View {
    /// 翻译宿主内置命令说明；扩展描述及参数候选保持提供者原文。
    pub fn command_description(&self, name: &str, original: &str) -> String {
        let builtin = crate::commands::COMMANDS
            .iter()
            .any(|item| item.name == name)
            || matches!(
                name,
                "/yolo" | "/approve" | "/permission" | "/prompt" | "/language"
            );
        if !builtin {
            return original.into();
        }
        let id = format!("command-{}", name.trim_start_matches('/'));
        let message = magumu_i18n::Message {
            namespace: "ui".into(),
            id,
            arguments: Default::default(),
        };
        self.catalog
            .format(self.language, &message)
            .map(|value| value.text)
            .unwrap_or_else(|_| original.into())
    }
}
