//! 自有群视图的事件合并与owner撤销清理，后台更新保持窗口身份。
use super::*;
use composition_compat::{Effect, Value};
use magumu_orchestration::EventKind;
use std::{cell::RefCell, time::Duration};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(super) struct View {
    /// 尚未显式打开时跳过完整业务快照读取。
    pub(super) selected: Option<Option<Id>>,
    /// 最后一次成功发布的版本，用户编辑后暂停后台覆盖。
    pub(super) revision: Option<u64>,
    pub(super) text: String,
}

/// 安装Future被撤销时先停止候选任务，清理登记成功后交给owner。
struct Installing {
    stop: CancellationToken,
    armed: bool,
}
impl Drop for Installing {
    fn drop(&mut self) {
        if self.armed {
            self.stop.cancel();
        }
    }
}

pub(super) async fn install(
    handler: Rc<Handler>,
    owner: &GuestContext,
    executor: &LocalExecutor,
) -> composition_compat::Result<()> {
    let stop = CancellationToken::new();
    let mut installing = Installing {
        stop: stop.clone(),
        armed: true,
    };
    // 订阅先于任务启动，避免安装后首个变化落入空档。
    let events = handler.client.subscribe();
    let task: Rc<RefCell<Option<tokio::task::JoinHandle<()>>>> =
        Rc::new(RefCell::new(None));
    let cleanup_task = task.clone();
    let cleanup_stop = stop.clone();
    let cleanup = executor.endpoint(move |_, _| {
        let task = cleanup_task.clone();
        let stop = cleanup_stop.clone();
        Box::pin(async move {
            Ok(Effect::new(
                Value::Null,
                Box::new(move |_| {
                    Box::pin(async move {
                        stop.cancel();
                        let pending = task.borrow_mut().take();
                        if let Some(pending) = pending {
                            pending.await.map_err(|error| {
                                composition_compat::Error::Script(
                                    error.to_string(),
                                )
                            })?;
                        }
                        Ok(())
                    })
                }),
            ))
        })
    })?;
    let task_stop = stop.clone();
    *task.borrow_mut() = Some(tokio::task::spawn_local(async move {
        tokio::select! {
            biased;
            _ = task_stop.cancelled() => {}
            _ = watch(handler, events) => {}
        }
    }));
    if let Err(error) = owner.invoke(cleanup, Value::Null).await {
        stop.cancel();
        let pending = task.borrow_mut().take();
        if let Some(pending) = pending {
            let _ = pending.await;
        }
        return Err(error);
    }
    installing.armed = false;
    Ok(())
}

async fn watch(
    handler: Rc<Handler>,
    mut events: tokio::sync::broadcast::Receiver<magumu_orchestration::Event>,
) {
    loop {
        match events.recv().await {
            Ok(event) if matches!(event.kind, EventKind::Closed) => return,
            Ok(event) if !matches!(event.kind, EventKind::Changed) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            Ok(_)
            | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
        }
        // 合并一批检查点，避免流式回执把完整投影推成高频刷新。
        tokio::time::sleep(Duration::from_millis(50)).await;
        while let Ok(event) = events.try_recv() {
            if matches!(event.kind, EventKind::Closed) {
                return;
            }
        }
        if let Err(error) = update(&handler).await {
            tracing::debug!(
                target: "magumu_group_view",
                error = %error,
                "群视图刷新暂停，等待显式重新打开",
            );
        }
    }
}

async fn update(handler: &Handler) -> composition_compat::Result<()> {
    let mut view = handler.view.lock().await;
    let result = update_locked(handler, &mut view).await;
    if result.is_err() {
        view.revision = None;
    }
    result
}

/// 成功发布和错误暂停共用同一次选择锁，显式重开保持线性顺序。
async fn update_locked(
    handler: &Handler,
    view: &mut View,
) -> composition_compat::Result<()> {
    let (Some(selected), Some(revision)) = (view.selected, view.revision)
    else {
        return Ok(());
    };
    if handler.buffer.revision().await? != revision {
        view.revision = None;
        return Ok(());
    }
    let snapshot = handler.client.snapshot().await.map_err(|error| {
        composition_compat::Error::Script(error.kind().into())
    })?;
    let text = render_snapshot(&snapshot, selected).map_err(|error| {
        composition_compat::Error::Script(error.kind().into())
    })?;
    if text == view.text {
        return Ok(());
    }
    let revision = handler.buffer.update(revision, text.clone()).await?;
    view.revision = Some(revision);
    view.text = text;
    Ok(())
}
