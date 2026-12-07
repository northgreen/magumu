//! 生产展示装配：应用配置只进入Desktop所持有的唯一Appearance。
//!
//! 依赖 DesktopSession 的主题权威，以其当前 revision 提交，不另存主题副本
use magumu_run_controller::{Error, Result};
use magumu_tui::components::DesktopSession;
use magumu_tui::configuration::theme::ThemeConfig;

/// 将启动配置提交给 Desktop 唯一主题权威，不缓存第二份主题状态
/// 权威缺失或修订提交失败返回 Configuration，保留界面的既有主题
pub async fn configure(ui: &DesktopSession, config: ThemeConfig) -> Result<()> {
    let appearance = ui
        .appearance()
        .ok_or_else(|| Error::Configuration("Desktop主题权威未装配".into()))?;
    appearance
        .configure(appearance.theme().revision, config.into())
        .await
        .map_err(|error| {
            Error::Configuration(format!("主题配置失败：{error}"))
        })?;
    Ok(())
}
