//! 显式模型发现命令及离线候选列表，不发布生成模型。
use magumu_run_controller::{
    Application, Error, ProviderConfig, Result, discovery::cache,
};
use std::path::Path;
use tokio_util::sync::CancellationToken;
pub mod commands;

/// 可信 CLI/TUI 共用执行入口；list 仅读缓存，discover 才联网。
pub async fn execute(
    application: &Application,
    providers: &[ProviderConfig],
    directory: &Path,
    command: &str,
    provider: Option<&str>,
) -> Result<String> {
    if !matches!(command, "list" | "discover") {
        return Err(Error::InvalidArguments(
            "models list|discover --provider NAME".into(),
        ));
    }
    if provider.is_some_and(|name| !providers.iter().any(|p| p.name == name)) {
        return Err(Error::Unknown(
            "指定的模型提供方不存在，请检查配置文件中的 providers 字段".into(),
        ));
    }
    let selected: Vec<_> = providers
        .iter()
        .filter(|p| provider.is_none_or(|name| p.name == name))
        .filter(|p| p.discovery.is_some())
        .collect();
    if selected.is_empty() {
        return Err(Error::Configuration(
            "没有启用模型发现的提供方，请检查配置文件中的 providers 字段"
                .into(),
        ));
    }
    let mut output = String::from("模型发现候选（待配置；尚未发布）\n");
    for provider in selected {
        let snapshot = if command == "discover" {
            Some(
                cache::refresh(
                    application,
                    directory,
                    provider,
                    CancellationToken::new(),
                )
                .await?,
            )
        } else {
            cache::load(directory, provider)?
        };
        render(&mut output, provider, snapshot);
    }
    Ok(output)
}
fn render(
    output: &mut String,
    provider: &ProviderConfig,
    snapshot: Option<cache::Snapshot>,
) {
    use std::fmt::Write;
    let Some(snapshot) = snapshot else {
        let _ =
            writeln!(output, "{}：尚无缓存，请显式 discover", provider.name);
        return;
    };
    let state = if snapshot.stale {
        "旧缓存"
    } else {
        "已刷新"
    };
    let _ = writeln!(
        output,
        "{} · {} · 时间 {} · 来源 {}",
        provider.name, state, snapshot.fetched_ms, snapshot.source
    );
    for model in snapshot.candidates.models {
        let _ = writeln!(output, "  {} [待配置]", model.id);
    }
    output.push_str("请将候选ID绑定明确的目录元数据或手填完整预算后配置模型\n");
}
