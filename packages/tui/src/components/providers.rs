//! 只观察UI提供者身份变化；调用、绘制和临时Scope不会触发自激刷新
use composition_compat::{
    Contract, Effect, ExportObject, GuestContext, LocalExecutor, Value,
    component_interface,
};
use composition_host::Application;
use magumu_session_api::{Error, Result};
use std::{cell::RefCell, rc::Rc, time::Duration};
use tokio_util::sync::CancellationToken;
struct ProvidersReady;
#[component_interface(namespace = "ui", name = "providers", version = 1)]
impl ProvidersReady {
    pub fn ready(&self) -> composition_compat::Result<()> {
        Ok(())
    }
}
fn contract() -> Contract {
    ProvidersReady::contract()
}
#[derive(composition_host::Component)]
#[component(contracts=vec![contract()],exports_async=activate_providers)]
struct ProvidersAssembly {
    #[inject]
    _desktop: super::desktop_service::DesktopApiClient,
    #[input]
    application: Application,
    #[input]
    changes: tokio::sync::watch::Sender<u64>,
    #[input]
    state: Rc<RefCell<crate::Ui>>,
}
async fn activate_providers(
    instance: Rc<ProvidersAssembly>,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Vec<composition_compat::Object>> {
    let stop = CancellationToken::new();
    let task = tokio::task::spawn_local(watch_providers(
        instance.application.clone(),
        owner.clone(),
        instance.changes.clone(),
        instance.state.clone(),
        stop.clone(),
    ));
    register_cleanup(&owner, &executor, task, stop).await?;
    Ok(vec![Rc::new(ProvidersReady).export(&executor, owner)?])
}
pub(super) async fn install(
    application: &Application,
    root: &GuestContext,
    changes: tokio::sync::watch::Sender<u64>,
    state: Rc<RefCell<crate::Ui>>,
) -> Result<()> {
    application
        .install_in::<ProvidersAssembly>(
            root,
            ProvidersAssemblyInputs {
                application: application.clone(),
                changes,
                state,
            },
        )
        .await
        .map_err(|error| Error::Protocol(format!("界面提供者监视：{error}")))?;
    Ok(())
}
async fn watch_providers(
    application: Application,
    parent: GuestContext,
    changes: tokio::sync::watch::Sender<u64>,
    state: Rc<RefCell<crate::Ui>>,
    cancel: CancellationToken,
) {
    let runtime = application.runtime();
    let mut discovery = runtime.subscribe_discovery();
    let interfaces = application.interfaces();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut previous = vec![];
    let mut previous_discovery = None;
    let mut presenter_revision = 0;
    let mut inspect = true;
    loop {
        let published = tokio::select! {
            biased;
            _ = cancel.cancelled() => return,
            result = discovery.changed() => {
                if result.is_err() { return; }
                inspect = true;
                true
            },
            _ = tick.tick() => false,
        };
        if published {
            // 非ui服务的Publication也能让候选命令变为可见。
            // 注册时的dirty可能已在候选隔离阶段消费，提交后须再次失效。
            state.borrow_mut().commands_dirty = true;
            super::desktop::touch(&changes);
        }
        // 后台轮询只访问小revision；不借用Ui跨await，也不逐按键RPC
        let appearance = state.borrow().appearance.clone();
        if let Some(appearance) = appearance
            && let Err(error) =
                appearance.poll_source(&application, &parent).await
        {
            state.borrow_mut().notify(
                crate::notifications::Level::Error,
                format!("配色更新失败（保留原主题）：{error}"),
            );
            changes.send_modify(|_| {});
        }
        let revision = state.borrow().tool_presenters.revision();
        if !inspect && revision == presenter_revision {
            continue;
        }
        inspect = false;
        let Ok(snapshot) = runtime.status().await else {
            return;
        };
        let current = snapshot
            .fibers
            .iter()
            .filter(|fiber| {
                fiber.provided.iter().any(|key| {
                    interfaces
                        .name_for(*key)
                        .is_some_and(|name| name.starts_with("ui."))
                })
            })
            .map(|fiber| {
                (
                    fiber.id,
                    fiber.epoch,
                    fiber.state,
                    fiber.retired,
                    fiber.failed_effect.clone(),
                )
            })
            .collect::<Vec<_>>();
        // Active不代表已经发布：候选realm也能有活跃实例，必须读取真实发现槽。
        let Ok(editor) = application.provider(super::editor::INTERFACE).await
        else {
            continue;
        };
        let Ok(diagram) = application.provider(crate::diagram::INTERFACE).await
        else {
            continue;
        };
        // 生命周期、发现槽与附属目录各自发布，不能用其中一项代替全部变化。
        if current == previous
            && previous_discovery == Some((editor, diagram))
            && revision == presenter_revision
        {
            continue;
        }
        let mut ui = state.borrow_mut();
        if ui.diagram_provider != diagram {
            ui.diagram_provider = diagram;
            ui.content_generation = ui.content_generation.wrapping_add(1);
            ui.projection_cache.clear();
            ui.history_lines.borrow_mut().clear();
            crate::render::markdown::invalidate_diagrams();
        }
        if let Some(appearance) = &ui.appearance {
            appearance.source_changed();
        }
        ui.external_editor = editor != ui.native_editor;
        drop(ui);
        // 只有展示目录真正发布才失效卡片，不能让普通UI装配重建未变正文。
        if revision != presenter_revision {
            super::tool_presenters::changed(&state, &changes);
            presenter_revision = revision;
        }
        state.borrow_mut().commands_dirty = true;
        previous = current;
        previous_discovery = Some((editor, diagram));
        // 提供者变化只请求重绘，不能污染用户输入revision
        changes.send_modify(|_| {});
    }
}
pub(super) async fn register_cleanup(
    owner: &GuestContext,
    executor: &LocalExecutor,
    task: tokio::task::JoinHandle<()>,
    stop: CancellationToken,
) -> composition_compat::Result<()> {
    let task = Rc::new(RefCell::new(Some(task)));
    let cleanup = executor.endpoint(move |_, _| {
        let task = task.clone();
        let stop = stop.clone();
        Box::pin(async move {
            Ok(Effect::new(
                Value::Null,
                Box::new(move |_| Box::pin(stop_watcher(task, stop))),
            ))
        })
    })?;
    owner.invoke(cleanup, Value::Null).await?;
    Ok(())
}
async fn stop_watcher(
    task: Rc<RefCell<Option<tokio::task::JoinHandle<()>>>>,
    stop: CancellationToken,
) -> composition_compat::Result<()> {
    stop.cancel();
    let task = task.borrow_mut().take();
    if let Some(task) = task {
        task.await.map_err(|error| {
            composition_compat::Error::Script(error.to_string())
        })?;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn generated_watch_service_keeps_previous_wire_contract() {
        let previous = Contract {
            interface: InterfaceId {
                namespace: "ui".into(),
                name: "providers".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "ready".into(),
                Method {
                    arguments: vec![],
                    output: Shape::Null,
                },
            )]),
        };
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
