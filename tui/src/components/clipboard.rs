//! 独立受管文本剪贴板；调用者仅传文本，不取得进程或终端句柄。
mod platform;
pub(crate) mod terminal;
use composition_compat::{
    Contract, ExportObject, GuestContext, component_interface,
};

/// 文本剪贴板的稳定接口；读取仅访问平台剪贴板，不查询终端。
pub const INTERFACE: &str = "ui.clipboard/v1";
/// 单次读写最大UTF-8字节数，同时限制后端内存与管道载荷。
pub const MAX_TEXT_BYTES: usize = 1024 * 1024;
/// 平台操作的明确失败类型；失败不会更改调用方选区。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
)]
#[component_value(name = "ui.clipboard.error", version = 1)]
pub enum ClipboardError {
    /// 当前平台没有可用的显示服务或剪贴板程序。
    Unavailable,
    /// UTF-8载荷超过公开单次预算。
    TooLarge,
    /// 后端进程失败；包含状态或IO错误，不包含正文。
    BackendFailed(String),
    /// 后端在两秒内未完成，已终止并回收。
    Timeout,
    /// 平台读取的字节无法作为UTF-8文本解释。
    InvalidUtf8,
}
impl std::fmt::Display for ClipboardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "剪贴板：{self:?}")
    }
}
impl std::error::Error for ClipboardError {}

/// 平台文本能力；进程按调用创建、有界等待并回收，无常驻后台任务。
#[derive(composition_host::Component)]
pub struct Clipboard {
    #[input]
    settings: crate::configuration::ClipboardSettings,
    #[input]
    application: magumu_orchestration::Application,
    #[input]
    root: GuestContext,
}
#[component_interface(namespace = "ui", name = "clipboard", version = 1)]
impl Clipboard {
    /// 写入原始UTF-8字节；超长在启动后端之前拒绝。
    pub async fn write_text(
        &self,
        text: String,
    ) -> composition_compat::Result<Result<(), ClipboardError>> {
        if text.len() > MAX_TEXT_BYTES {
            return Ok(Err(ClipboardError::TooLarge));
        }
        let result = platform::write(text.clone()).await;
        if result.is_ok() || !self.settings.osc52 {
            return Ok(result);
        }
        if text.len() > 65_536 {
            return Ok(Err(ClipboardError::TooLarge));
        }
        Ok(self.write_terminal(text).await)
    }
    /// 读取有界UTF-8文本；终端OSC52读取始终禁用。
    pub async fn read_text(
        &self,
    ) -> composition_compat::Result<Result<String, ClipboardError>> {
        Ok(platform::read().await)
    }
}
/// 返回含类型化错误的公开契约。
pub fn contract() -> Contract {
    Clipboard::contract()
}
/// 在UI的受管根下装配平台后端；后续使用方经core申请该接口。
pub(crate) async fn install(
    application: &magumu_orchestration::Application,
    root: &GuestContext,
    settings: crate::configuration::ClipboardSettings,
) -> magumu_orchestration::Result<()> {
    application
        .install_in::<Clipboard>(
            root,
            ClipboardInputs {
                settings,
                application: application.clone(),
                root: root.clone(),
            },
        )
        .await
        .map_err(|error| {
            magumu_orchestration::Error::Protocol(format!(
                "剪贴板装配：{error}"
            ))
        })?;
    Ok(())
}
