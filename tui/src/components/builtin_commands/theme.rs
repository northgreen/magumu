//! 命令只解释操作和展示结果；主题数据、覆盖与revision只存于Appearance
use super::registry;
use crate::components::appearance::{ThemeManagerClient, ThemeStatus};
use composition_compat::component_interface;
use magumu_orchestration::{Error, Result};

pub(super) struct ThemeCompleter {
    pub theme: ThemeManagerClient,
}
#[component_interface(
    namespace = "ui",
    name = "argument_completer",
    version = 1
)]
impl ThemeCompleter {
    pub async fn complete(
        &self,
        request: registry::CompleteInput,
    ) -> composition_compat::Result<Result<Vec<registry::CompleteValue>>> {
        // 主题名称目录是独立元数据，不为补几个名字复制两份完整样式快照。
        // 组名需要一个权威快照；接受前会再次查询并比较 revision。
        let (names, revision) = match request.parameter.as_str() {
            "主题" => (self.theme.list().await?, 0),
            "高亮组" => {
                let snapshot = self.theme.snapshot().await?;
                (
                    snapshot
                        .diagnostics
                        .into_iter()
                        .map(|group| group.group)
                        .collect(),
                    snapshot.revision,
                )
            }
            _ => (vec![], 0),
        };
        Ok(Ok(names
            .into_iter()
            .filter(|name| name.starts_with(&request.prefix))
            .take(100)
            .map(|name| registry::CompleteValue {
                revision,
                value: name.clone(),
                label: name,
                description: "主题目录".into(),
            })
            .collect()))
    }
}

pub(super) async fn invoke(
    theme: &ThemeManagerClient,
    text: &str,
) -> composition_compat::Result<Result<registry::Execution>> {
    let tokens = crate::command_syntax::tokenize(text);
    let words = tokens
        .iter()
        .map(|token| token.value.as_str())
        .collect::<Vec<_>>();
    let message = match words.as_slice() {
        ["/theme", "list"] => theme.list().await?.join(" · "),
        ["/theme"] | ["/theme", "snapshot"] => {
            snapshot(theme.snapshot().await?)
        }
        ["/theme", "select", name] => {
            let revision = theme.snapshot().await?.revision;
            let revision = match theme.select(revision, (*name).into()).await? {
                Ok(revision) => revision,
                Err(error) => {
                    return Ok(Err(Error::Configuration(error.to_string())));
                }
            };
            format!("主题 {name} · revision {revision}")
        }
        ["/theme", "reload"] => match theme.reload().await? {
            Ok(revision) => format!("主题重载 · revision {revision}"),
            Err(error) => {
                return Ok(Err(Error::Configuration(error.to_string())));
            }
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
