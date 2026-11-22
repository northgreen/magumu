//! 命令只解释操作和展示结果；主题数据、覆盖与revision只存于Appearance
use super::registry;
use crate::components::appearance::{ThemeManagerClient, ThemeStatus};
use next_agent::{Error, Result};

pub(super) async fn invoke(
    theme: &ThemeManagerClient,
    text: &str,
) -> composition_compat::Result<Result<registry::Execution>> {
    let words = text.split_whitespace().collect::<Vec<_>>();
    let message = match words.as_slice() {
        ["/theme", "list"] => theme.list().await?.join(" · "),
        ["/theme"] | ["/theme", "snapshot"] => snapshot(theme.snapshot().await?),
        ["/theme", "select", name] => {
            let revision = theme.snapshot().await?.revision;
            let revision = match theme.select(revision, (*name).into()).await? {
                Ok(revision) => revision,
                Err(error) => return Ok(Err(Error::Configuration(error.to_string()))),
            };
            format!("主题 {name} · revision {revision}")
        }
        ["/theme", "reload"] => match theme.reload().await? {
            Ok(revision) => format!("主题重载 · revision {revision}"),
            Err(error) => return Ok(Err(Error::Configuration(error.to_string()))),
        },
        ["/theme", "group", name] => group(theme.snapshot().await?, name),
        _ => {
            return Ok(Err(Error::InvalidArguments(
                "/theme list|select NAME|reload|snapshot|group NAME".into(),
            )));
        }
    };
    Ok(Ok(registry::Execution::Notice(message)))
}

fn snapshot(state: ThemeStatus) -> String {
    let missing = state
        .diagnostics
        .iter()
        .filter(|group| !group.assigned)
        .count();
    format!(
        "主题 {} · revision {} · {:?} · provider {:?} · 缺失 {}组 · 错误 {:?}",
        state.settings.theme,
        state.revision,
        state.effective_color_mode,
        state.provider,
        missing,
        state.source_error,
    )
}
fn group(state: ThemeStatus, name: &str) -> String {
    match state
        .diagnostics
        .into_iter()
        .find(|group| group.group == name)
    {
        Some(group) => format!(
            "{} · {} · 已赋值 {} · {}",
            group.group,
            group.assignment_source,
            group.assigned,
            group.declarations.join("；"),
        ),
        None => format!("未声明/未赋值高亮组：{name}"),
    }
}
