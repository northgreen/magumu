//! 发布目录发现、真实 ABI 与纯数据组件验收入口。
use super::Installation;
use magumu_run_controller::{Error, Result};
use serde::Serialize;

#[derive(Serialize)]
struct Module {
    name: String,
    role: String,
    path: String,
    interface: composition_compat::InterfaceId,
}
#[derive(Serialize)]
struct Report {
    verified: bool,
    modules: Vec<Module>,
}

/// `modules list|verify` 在业务启动前访问宿主邻接发布目录。
///
/// `verify` 对固定纯数据组件执行受管业务探测，随后排空 ABI 工作线程；
/// 正式服务装配和权限准入仍由唯一宿主负责。
pub async fn command(
    mut arguments: impl Iterator<Item = String>,
) -> Result<()> {
    let action = arguments.next().unwrap_or_else(|| "list".into());
    if !matches!(action.as_str(), "list" | "verify")
        || arguments.next().is_some()
    {
        return Err(Error::InvalidArguments("modules list|verify".into()));
    }
    let installation = Installation::current().map_err(foreign)?;
    let mut modules = Vec::new();
    for name in installation.module_names() {
        let artifact = installation.module(name).map_err(foreign)?;
        if action == "verify" {
            super::component::verify_artifact(&artifact)
                .await
                .map_err(foreign)?;
        }
        modules.push(Module {
            name: artifact.name().into(),
            role: artifact.role().into(),
            path: artifact.path().display().to_string(),
            interface: artifact.interface().clone(),
        });
    }
    println!(
        "{}",
        serde_json::to_string(&Report {
            verified: action == "verify",
            modules,
        })?
    );
    Ok(())
}
fn foreign(error: super::Error) -> Error {
    Error::Configuration(error.to_string())
}
