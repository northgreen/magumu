//! 工具展示是独立的只读投影，不参与工具执行、授权或模型结果构造
//! 注册者必须持有宿主签发的只读工具绑定，不能只凭工具名冒充；不向UI授予execute能力
pub mod bindings;
mod registration;
use super::document::{Document, NativeBlock};
use composition_compat::{
    Contract, Effect, GuestContext, InterfaceId, Method, Object, Shape, Value,
};
use composition_host::Application;
use next_agent::{Error, Result, ToolExecution};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio::sync::watch;
pub const INTERFACE: &str = "ui.tool_presenters/v1";
#[derive(Clone, Default)]
pub(crate) struct Directory {
    entries: Rc<RefCell<BTreeMap<(String, u64), Entry>>>,
    bindings: Rc<RefCell<std::collections::BTreeSet<String>>>,
}
#[derive(Clone)]
struct Entry {
    owner: composition_core::ActivationOwner,
    tool: composition_core::BindingId,
    handler: Object,
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registration {
    pub tool: String,
    pub generation: u64,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub version: u32,
    pub mode: String,
    pub execution: ToolExecution,
}
#[derive(Clone)]
pub(crate) struct View {
    pub source: ToolExecution,
    pub owner: Option<composition_core::BindingId>,
    pub blocks: Option<Vec<NativeBlock>>,
    pub error: Option<String>,
}
fn id(name: &str) -> InterfaceId {
    InterfaceId {
        namespace: "ui".into(),
        name: name.into(),
        major: 1,
    }
}
pub fn presenter_contract() -> Contract {
    Contract {
        interface: id("tool_presenter"),
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "project".into(),
            Method {
                arguments: vec![Shape::String],
                output: Shape::String,
            },
        )]),
    }
}
pub fn contract() -> Contract {
    Contract {
        interface: id("tool_presenters"),
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "register".into(),
            Method {
                arguments: vec![
                    Shape::String,
                    Shape::Dynamic,
                    Shape::Object(id("tool_presenter")),
                ],
                output: Shape::Null,
            },
        )]),
    }
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::InvalidOperation(error.to_string())
}
fn bridge(error: impl std::fmt::Display) -> Error {
    Error::Protocol(format!("工具展示：{error}"))
}
async fn catalog(app: &Application) -> Result<Vec<next_agent::ToolSpec>> {
    let name = next_agent::components::catalog::INTERFACE;
    let scope = app
        .scope_root("ui.presenter-catalog", vec![name.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(name).await.map_err(bridge)?;
        let Value::String(output) = scope
            .call(&object, "snapshot", vec![])
            .await
            .map_err(bridge)?
        else {
            return Err(bridge("工具目录返回类型错误"));
        };
        Ok(serde_json::from_str(&output)?)
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|result| cleanup.map(|_| result))
}
fn changed(state: &Rc<RefCell<crate::Ui>>, changes: &watch::Sender<u64>) {
    let mut ui = state.borrow_mut();
    ui.tool_views.clear();
    ui.history_lines.borrow_mut().clear();
    ui.content_generation = ui.content_generation.wrapping_add(1);
    changes.send_modify(|revision| *revision = revision.wrapping_add(1));
}
pub(super) use registration::install;

/// 异步准备调用展示器，render只消费缓存；失败缓存到输入/提供者变化，避免每帧重试
pub(super) async fn prepare(
    app: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<crate::Ui>>,
    changes: &watch::Sender<u64>,
) -> Result<()> {
    let started = std::time::Instant::now();
    let (directory, specs) = {
        let ui = state.borrow();
        let issued = ui.tool_presenters.bindings.borrow();
        (
            ui.tool_presenters.clone(),
            ui.snapshot
                .catalog
                .iter()
                .filter(|spec| !issued.contains(&bindings::interface(spec)))
                .cloned()
                .collect(),
        )
    };
    bindings::ensure(app, root, &directory, specs).await?;
    let (directory, executions) = {
        let ui = state.borrow();
        let entries = ui.tool_presenters.entries.borrow();
        if entries.is_empty() {
            return Ok(());
        }
        let agents = ui
            .desktop
            .arrange(ui.last_area)
            .into_iter()
            .filter_map(|place| ui.desktop.window(place.window))
            .filter_map(|window| ui.desktop.buffer(window.buffer))
            .filter(|buffer| {
                matches!(
                    buffer.content.kind,
                    crate::BufferKind::Conversation | crate::BufferKind::Tools
                )
            })
            .filter_map(|buffer| buffer.content.agent)
            .collect::<std::collections::BTreeSet<_>>();
        (
            ui.tool_presenters.clone(),
            ui.snapshot
                .tools
                .iter()
                .rev()
                .filter(|execution| agents.contains(&execution.agent))
                .filter(|execution| {
                    entries.contains_key(&(execution.name.clone(), execution.tool_generation))
                })
                .filter(|execution| {
                    let owner = entries[&(execution.name.clone(), execution.tool_generation)]
                        .owner
                        .identity();
                    !ui.tool_views
                        .get(&(execution.run, execution.id.clone()))
                        .is_some_and(|view| view.owner == Some(owner) && view.source == **execution)
                })
                .take(256)
                .cloned()
                .collect::<Vec<_>>(),
        )
    };
    for source in executions {
        let key = (source.run, source.id.clone());
        let entry = directory
            .entries
            .borrow()
            .get(&(source.name.clone(), source.tool_generation))
            .cloned();
        let owner = entry.as_ref().map(|entry| entry.owner.identity());
        if state
            .borrow()
            .tool_views
            .get(&key)
            .is_some_and(|view| view.owner == owner && view.source == source)
        {
            continue;
        }
        let Some(entry) = entry else {
            state.borrow_mut().tool_views.remove(&key);
            continue;
        };
        if started.elapsed() > Duration::from_millis(150) {
            changes.send_modify(|revision| *revision = revision.wrapping_add(1));
            break;
        }
        let result = project(app, root, &entry, &source).await;
        if entry.owner.pin_live().await.is_err() {
            continue;
        }
        let (blocks, error) = match result {
            Ok(blocks) => (Some(blocks), None),
            Err(error) => (None, Some(error.to_string())),
        };
        let mut ui = state.borrow_mut();
        if !ui
            .snapshot
            .tools
            .iter()
            .any(|execution| execution == &source)
        {
            continue;
        }
        ui.tool_views.insert(
            key,
            View {
                source,
                owner,
                blocks,
                error,
            },
        );
        while ui.tool_views.len() > 256 {
            ui.tool_views.pop_first();
        }
        ui.history_lines.borrow_mut().clear();
        ui.content_generation = ui.content_generation.wrapping_add(1);
    }
    Ok(())
}
async fn project(
    app: &Application,
    root: &GuestContext,
    entry: &Entry,
    source: &ToolExecution,
) -> Result<Vec<NativeBlock>> {
    let _pin = entry.owner.pin_live().await.map_err(bridge)?;
    // 原工具退役后不使用仍在目录中的旧展示器，也不重定向到同名新实现
    let status = app.status().await.map_err(bridge)?;
    if status
        .get(entry.tool.fiber)
        .is_none_or(|status| status.epoch != entry.tool.epoch || status.retired)
    {
        return Err(bridge("原工具提供者已退役"));
    }
    let scope = app
        .scope_in(root, "ui.tool-presentation", vec![])
        .await
        .map_err(bridge)?;
    let request = Request {
        version: 1,
        mode: "compact".into(),
        execution: source.clone(),
    };
    let input = tokio::task::spawn_blocking(move || serde_json::to_string(&request))
        .await
        .map_err(bridge)??;
    let result = tokio::time::timeout(
        Duration::from_millis(100),
        entry
            .handler
            .invoke(&scope.context(), "project", vec![Value::String(input)]),
    )
    .await
    .map_err(|_| bridge("展示器超过100ms预算"));
    // 超时仅停止等待，Scope Drop请求回收；不能在此无限等待一个坏展示器阻塞所有内容
    let result = result
        .and_then(|result| result.map_err(bridge))
        .and_then(|value| {
            let Value::String(json) = value else {
                return Err(bridge("展示器结果必须是Document JSON"));
            };
            if json.len() > 8_388_608 {
                return Err(bridge("展示结果超过8MiB"));
            }
            Ok(json)
        });
    let result = match result {
        Ok(json) => tokio::task::spawn_blocking(move || {
            let document: Document = serde_json::from_str(&json)?;
            document.tool_blocks()
        })
        .await
        .map_err(bridge)?,
        Err(error) => Err(error),
    };
    drop(scope);
    result
}
