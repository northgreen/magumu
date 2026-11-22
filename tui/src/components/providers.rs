//! 只观察UI提供者身份变化；调用、绘制和临时Scope不会触发自激刷新
use composition_compat::{
    Contract, Effect, ExportObject, GuestContext, LocalExecutor, Value, component_interface,
};
use next_agent::{Application, Error, Result};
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
    let interfaces = application.interfaces();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut previous = vec![];
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return,
            _ = tick.tick() => {},
        }
        // 后台轮询只访问小revision；不借用Ui跨await，也不逐按键RPC
        let appearance = state.borrow().appearance.clone();
        if let Some(appearance) = appearance
            && let Err(error) = appearance.poll_source(&application, &parent).await
        {
            state.borrow_mut().message = format!("配色更新失败（保留原主题）：{error}");
            changes.send_modify(|_| {});
        }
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
        if current == previous {
            continue;
        }
        let editor_key = interfaces.service_key(super::editor::INTERFACE).ok();
        let editor = snapshot
            .fibers
            .iter()
            .find(|fiber| {
                !fiber.retired
                    && fiber.state == composition_core::FiberState::Active
                    && editor_key.is_some_and(|key| fiber.provided.contains(&key))
            })
            .map(|fiber| composition_core::BindingId {
                fiber: fiber.id,
                epoch: fiber.epoch,
            });
        let mut ui = state.borrow_mut();
        let diagram_key = interfaces.service_key(crate::diagram::INTERFACE).ok();
        let diagram = snapshot
            .fibers
            .iter()
            .find(|fiber| {
                !fiber.retired
                    && fiber.state == composition_core::FiberState::Active
                    && diagram_key.is_some_and(|key| fiber.provided.contains(&key))
            })
            .map(|fiber| composition_core::BindingId {
                fiber: fiber.id,
                epoch: fiber.epoch,
            });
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
        state.borrow_mut().commands_dirty = true;
        previous = current;
        // 提供者变化只请求重绘，不能污染用户输入revision
        changes.send_modify(|_| {});
    }
}
async fn register_cleanup(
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
        task.await
            .map_err(|error| composition_compat::Error::Script(error.to_string()))?;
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
