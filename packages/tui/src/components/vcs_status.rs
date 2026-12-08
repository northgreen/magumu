//! 后台串行采样与有界路径缓存；paint 仅消费已提交的状态快照。
use composition_compat::{
    ExportObject, GuestContext, LocalExecutor, component_interface,
};
use composition_host::Application;
use magumu_session_api::{Error, Result};
use magumu_tools_provider::vcs;
use std::{
    cell::RefCell, collections::BTreeMap, path::PathBuf, rc::Rc, time::Duration,
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Entry {
    NoRepository,
    Ready(vcs::Status),
    Failed,
}
#[derive(Default)]
pub(crate) struct Cache {
    entries: BTreeMap<PathBuf, Entry>,
}
impl Cache {
    pub(crate) fn label(&self, path: &std::path::Path) -> String {
        match self.entries.get(path) {
            None => "VCS 查询中".into(),
            Some(Entry::NoRepository) => "无仓库".into(),
            Some(Entry::Failed) => "VCS 查询失败".into(),
            Some(Entry::Ready(status)) => {
                let kind = if status.kind == vcs::Kind::Git {
                    "Git"
                } else {
                    "JJ"
                };
                let commit = status
                    .commit
                    .as_deref()
                    .map(short)
                    .unwrap_or_else(|| "未提交".into());
                let change = status
                    .change
                    .as_deref()
                    .map(|id| format!(" / {}", short(id)))
                    .unwrap_or_default();
                let dirty = if status.dirty { " *" } else { "" };
                format!("{kind} {commit}{change}{dirty}")
            }
        }
    }
    fn update(&mut self, path: PathBuf, entry: Entry) -> bool {
        if self.entries.get(&path) == Some(&entry) {
            return false;
        }
        if self.entries.len() >= 64 && !self.entries.contains_key(&path) {
            self.entries.clear();
        }
        self.entries.insert(path, entry);
        true
    }
}
fn short(id: &str) -> String {
    id.chars()
        .filter(|value| value.is_ascii_alphanumeric())
        .take(8)
        .collect()
}
struct Ready;
#[component_interface(namespace = "ui", name = "vcs_status", version = 1)]
impl Ready {
    pub fn ready(&self) -> composition_compat::Result<()> {
        Ok(())
    }
}
#[derive(composition_host::Component)]
#[component(contracts=vec![Ready::contract()],exports_async=activate)]
struct Monitor {
    #[inject]
    _directory: vcs::DirectoryClient,
    #[input]
    application: Application,
    #[input]
    state: Rc<RefCell<crate::Ui>>,
    #[input]
    changes: tokio::sync::watch::Sender<u64>,
}
async fn activate(
    monitor: Rc<Monitor>,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Vec<composition_compat::Object>> {
    let stop = CancellationToken::new();
    let task =
        tokio::task::spawn_local(watch(monitor, owner.clone(), stop.clone()));
    super::providers::register_cleanup(&owner, &executor, task, stop).await?;
    Ok(vec![Rc::new(Ready).export(&executor, owner)?])
}
pub(super) async fn install(
    application: &Application,
    root: &GuestContext,
    state: Rc<RefCell<crate::Ui>>,
    changes: tokio::sync::watch::Sender<u64>,
) -> Result<()> {
    application
        .install_in::<Monitor>(
            root,
            MonitorInputs {
                application: application.clone(),
                state,
                changes,
            },
        )
        .await
        .map_err(|error| Error::Protocol(format!("VCS 状态监视：{error}")))?;
    Ok(())
}
async fn watch(
    monitor: Rc<Monitor>,
    owner: GuestContext,
    stop: CancellationToken,
) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = stop.cancelled() => return,
            _ = tick.tick() => {},
        }
        let path = monitor
            .state
            .borrow()
            .agent()
            .map(|agent| agent.workspace.clone());
        let Some(path) = path else { continue };
        // 每次查询独立 Scope，返回的仓库对象随它释放，避免每秒积累导出对象。
        let result =
            query(&monitor.application, &owner, path.clone(), &stop).await;
        let entry = match result {
            Ok(Some(status)) => Entry::Ready(status),
            Ok(None) => Entry::NoRepository,
            Err(_) => Entry::Failed,
        };
        if monitor.state.borrow_mut().vcs_status.update(path, entry) {
            super::desktop::touch(&monitor.changes);
        }
    }
}
async fn query(
    application: &Application,
    owner: &GuestContext,
    path: PathBuf,
    stop: &CancellationToken,
) -> Result<Option<vcs::Status>> {
    let scope = application
        .scope_in(owner, "ui.vcs.query", vec![vcs::DIRECTORY.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let directory = vcs::DirectoryClient::new(
            scope.require(vcs::DIRECTORY).await.map_err(bridge)?,
            scope.context(),
        )
        .map_err(bridge)?;
        let repository = directory
            .open(path.into())
            .await
            .map_err(bridge)?
            .map_err(|error| Error::Io(format!("VCS：{error:?}")))?;
        let Some(repository) = repository else {
            return Ok(None);
        };
        let repository =
            vcs::RepositoryClient::new(repository.object, scope.context())
                .map_err(bridge)?;
        let (control, guard) = magumu_session_api::vcs::control::export(
            application,
            scope.context(),
            stop,
        )?;
        let result = repository
            .status_cancellable(
                composition_compat::portable::ServiceRef::new(control.into())
                    .map_err(bridge)?,
            )
            .await;
        drop(guard);
        result
            .map_err(bridge)?
            .map(Some)
            .map_err(|error| Error::Io(format!("VCS：{error:?}")))
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("VCS 状态：{error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn status_labels_distinguish_repository_failures_and_merge_identical_samples()
     {
        let path = PathBuf::from("/tmp/workspace");
        let mut cache = Cache::default();
        assert_eq!(cache.label(&path), "VCS 查询中");
        assert!(cache.update(path.clone(), Entry::NoRepository));
        assert!(!cache.update(path.clone(), Entry::NoRepository));
        assert_eq!(cache.label(&path), "无仓库");
        cache.update(path.clone(), Entry::Failed);
        assert_eq!(cache.label(&path), "VCS 查询失败");
        let mut status = vcs::Status {
            root: path.clone().into(),
            kind: vcs::Kind::Git,
            commit: None,
            change: None,
            dirty: false,
        };
        cache.update(path.clone(), Entry::Ready(status.clone()));
        assert_eq!(cache.label(&path), "Git 未提交");
        status.kind = vcs::Kind::Jujutsu;
        status.commit = Some("0123456789abcdef".into());
        status.change = Some("abcdefghijklmnop".into());
        status.dirty = true;
        cache.update(path.clone(), Entry::Ready(status));
        assert_eq!(cache.label(&path), "JJ 01234567 / abcdefgh *");
        assert_eq!(
            cache.label(PathBuf::from("/tmp/other").as_path()),
            "VCS 查询中"
        );
    }
}
