//! 生产展示装配：应用配置只进入Desktop所持有的唯一Appearance。
use next_agent::{Error, Result, theme::ThemeConfig};
use next_tui::components::DesktopSession;

pub async fn configure(ui: &DesktopSession, config: ThemeConfig) -> Result<()> {
    let appearance = ui
        .appearance()
        .ok_or_else(|| Error::Configuration("Desktop主题权威未装配".into()))?;
    appearance
        .configure(appearance.theme().revision, config.into())
        .await
        .map_err(|error| Error::Configuration(format!("主题配置失败：{error}")))?;
    Ok(())
}
