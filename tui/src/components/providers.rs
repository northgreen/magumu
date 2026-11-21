//! 只观察UI提供者身份变化；调用、绘制和临时Scope不会触发自激刷新
use composition_compat::{
    Contract, Effect, GuestContext, InterfaceId, Method, Object, Shape, Value,
};
use next_agent::{Application, Error, Result};
use std::{collections::BTreeMap, time::Duration};
use tokio_util::sync::CancellationToken;
fn contract() -> Contract {
    Contract {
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
    }
}
pub(super) async fn install(
    application: &Application,
    root: &GuestContext,
    changes: tokio::sync::watch::Sender<u64>,
    state: std::rc::Rc<std::cell::RefCell<crate::Ui>>,
) -> Result<()> {
    let runtime = application.runtime();
    let interfaces = application.interfaces();
    application
        .provide_in(
            root,
            contract(),
            vec![super::desktop::DESKTOP.into()],
            move |owner, executor| {
                let state = state.clone();
                let (runtime, interfaces, changes) =
                    (runtime.clone(), interfaces.clone(), changes.clone());
                Box::pin(async move {
                    let stop = CancellationToken::new();
                    let cancel = stop.clone();
                    let task = tokio::task::spawn_local(async move {
                        let mut tick = tokio::time::interval(Duration::from_millis(100));
                        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                        let mut previous = vec![];
                        loop {
                            tokio::select! {biased;_=cancel.cancelled()=>return,_=tick.tick()=>{}}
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
                            if current != previous {
                                let editor_key =
                                    interfaces.service_key(super::editor::INTERFACE).ok();
                                let editor = snapshot
                                    .fibers
                                    .iter()
                                    .find(|fiber| {
                                        !fiber.retired
                                            && fiber.state == composition_core::FiberState::Active
                                            && editor_key
                                                .is_some_and(|key| fiber.provided.contains(&key))
                                    })
                                    .map(|fiber| composition_core::BindingId {
                                        fiber: fiber.id,
                                        epoch: fiber.epoch,
                                    });
                                let mut ui = state.borrow_mut();
                                if let Some(appearance) = &ui.appearance {
                                    appearance.source_changed();
                                }
                                ui.external_editor = editor != ui.native_editor;
                                drop(ui);
                                state.borrow_mut().commands_dirty = true;
                                previous = current;
                                // 提供者变更只请求重绘；内容提交另有epoch校验，不能污染用户输入revision
                                changes.send_modify(|_| {});
                            }
                        }
                    });
                    let task = std::rc::Rc::new(std::cell::RefCell::new(Some(task)));
                    let cleanup = executor.endpoint(move |_, _| {
                        let task = task.clone();
                        let stop = stop.clone();
                        Box::pin(async move {
                            Ok(Effect::new(
                                Value::Null,
                                Box::new(move |_| {
                                    Box::pin(async move {
                                        stop.cancel();
                                        let task = task.borrow_mut().take();
                                        if let Some(task) = task {
                                            task.await.map_err(|error| {
                                                composition_compat::Error::Script(error.to_string())
                                            })?;
                                        }
                                        Ok(())
                                    })
                                }),
                            ))
                        })
                    })?;
                    owner.invoke(cleanup, Value::Null).await?;
                    Object::export(&executor, owner, contract(), move |_, _, _| {
                        Box::pin(async { Ok(Effect::read(Value::Null)) })
                    })
                })
            },
        )
        .await
        .map_err(|error| Error::Protocol(format!("界面提供者监视：{error}")))?;
    Ok(())
}
