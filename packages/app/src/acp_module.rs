//! ACP官方发布物薄接线；只在应用层发现清单，定位过程不执行模块。
use crate::distribution::Installation;
use magumu_run_controller::{Error, Result};

/// 从真实宿主代次的官方清单取得ACP路径和SHA-256，保留发布错误分类。
pub fn official() -> Result<magumu_acp::ModuleLocation> {
    let installation = Installation::current().map_err(configuration)?;
    from_installation(&installation)
}
/// 显式可信发布代次的纯定位入口，供隔离发布验收复用。
pub fn from_installation(
    installation: &Installation,
) -> Result<magumu_acp::ModuleLocation> {
    let artifact = installation
        .module("magumu_acp_module")
        .map_err(configuration)?;
    magumu_acp::ModuleLocation::new(
        artifact.path().to_owned(),
        artifact.sha256().to_owned(),
    )
}
fn configuration(error: crate::distribution::Error) -> Error {
    Error::Configuration(error.to_string())
}
