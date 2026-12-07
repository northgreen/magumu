//! 本地化权威与绘制快照；宿主可查询有效语言用于后续请求的实时槽位。
pub(crate) mod commands;
mod presentation;
#[cfg(test)]
mod publication_tests;
mod resources;
mod service;
mod state;
#[cfg(test)]
mod tests;

pub(crate) use service::install;
pub use service::{CONTROL, INTERFACE, Registration, Resource, Status};
pub use service::{
    LocaleControl, LocaleControlClient, LocaleService, LocaleServiceClient,
};
pub use state::Localization;

/// 同一快照上的只读译文查询，不读取资源文件或等待组件。
#[derive(Clone)]
pub struct View {
    pub(crate) catalog: magumu_i18n::Catalog,
    pub(crate) language: magumu_i18n::Locale,
}

impl View {
    /// 将拥有型显示参数交给消息目录；业务标识和原始正文只作为参数。
    pub fn fields<const N: usize>(
        &self,
        id: &str,
        fields: [(&str, String); N],
    ) -> String {
        self.text(
            id,
            fields
                .into_iter()
                .map(|(name, value)| {
                    (name.into(), magumu_i18n::Argument::Text(value))
                })
                .collect(),
        )
    }
    /// 使用稳定ID和显式参数解析内置界面消息。
    pub fn text(&self, id: &str, arguments: magumu_i18n::Arguments) -> String {
        let message = magumu_i18n::Message {
            namespace: "ui".into(),
            id: id.into(),
            arguments,
        };
        self.catalog
            .format(self.language, &message)
            .map(|value| value.text)
            .unwrap_or_else(|error| {
                tracing::warn!(message_id = id, error = %error, "界面消息解析失败");
                format!("[{id}]")
            })
    }

    /// 查询没有参数的内置消息；结果只用于显示。
    pub fn label(&self, id: &str) -> String {
        self.text(id, Default::default())
    }
}
