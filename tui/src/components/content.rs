//! 内置内容也通过独立core提供者投影；异步扩展只返回Document数据
//!
//! 投影在绘制之外完成；提交前核对界面revision、Buffer revision和提供者代次，
//! 迟到结果不能覆盖新草稿或替换后的内容。超时/退役保留已有内容并标记离线
use super::document::Document;
use crate::{BufferKind, Ui, framework::BufferId};
use composition_compat::{
    Contract, Effect, ExportObject, GuestContext, InterfaceId, ObjectRef, Value as Wire,
    component_interface,
};
use next_agent::{Application, Error, Result};
use std::{cell::RefCell, collections::BTreeSet, rc::Rc, time::Duration};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
struct CancelOnDrop(CancellationToken);
struct ContentSource {
    state: Rc<RefCell<Ui>>,
    changes: watch::Sender<u64>,
    token: CancellationToken,
    revision: u64,
}
#[component_interface(namespace = "ui", name = "content_source", version = 1)]
impl ContentSource {
    pub async fn cancelled(&self) -> composition_compat::Result<()> {
        self.token.cancelled().await;
        Ok(())
    }
    pub fn read(&self, input: String) -> composition_compat::Result<String> {
        if self.token.is_cancelled() || *self.changes.borrow() != self.revision {
            return Err(foreign("内容快照已过期"));
        }
        let query = serde_json::from_str(&input).map_err(foreign)?;
        let output = serde_json::to_string(&read(&self.state.borrow(), query)).map_err(foreign)?;
        if output.len() > 8_388_608 {
            return Err(foreign("读取结果超过8MiB，请分页"));
        }
        Ok(output)
    }
}
struct ContentProvider {
    state: Rc<RefCell<Ui>>,
    kind: BufferKind,
    identity: composition_core::BindingId,
}
#[component_interface(namespace = "ui", name = "content_template", version = 1)]
impl ContentProvider {
    pub async fn project(
        &self,
        input: String,
        source: ObjectRef<ContentSource>,
    ) -> composition_compat::Result<String> {
        let request: ContentRequest = serde_json::from_str(&input).map_err(foreign)?;
        let (projection, slot) = {
            let state = self.state.borrow();
            let buffer = state
                .desktop
                .buffer(BufferId(request.buffer))
                .ok_or_else(|| foreign("Buffer不存在"))?;
            if buffer.content.kind != self.kind {
                return Err(foreign("内容提供者与Buffer类型不匹配"));
            }
            let projection = crate::render::project_buffer(&state, buffer.id);
            let slot = state
                .native_documents
                .get(&source.object.identity())
                .filter(|slot| slot.owner == self.identity)
                .map(|slot| slot.document.clone());
            (projection, slot)
        };
        if let Some(slot) = slot {
            let document = tokio::task::spawn_blocking(move || {
                super::document::NativeDocument::capture(projection)
            })
            .await
            .map_err(foreign)?
            .map_err(foreign)?;
            *slot.borrow_mut() = Some(document);
            return Ok(String::new());
        }
        let output = tokio::task::spawn_blocking(move || {
            serde_json::to_string(&Document::capture(projection))
        })
        .await
        .map_err(foreign)?
        .map_err(foreign)?;
        if output.len() > 8_388_608 {
            return Err(foreign("内容投影超过8MiB，请分页读取"));
        }
        Ok(output)
    }
}
// 同进程内置提供者仍经core调用，只将拥有型结果放入一次性请求槽；插件继续使用严格JSON
struct NativeDelivery {
    state: Rc<RefCell<Ui>>,
    id: u64,
}
pub(crate) struct NativeSlot {
    pub owner: composition_core::BindingId,
    pub document: Rc<RefCell<Option<super::document::NativeDocument>>>,
}
impl Drop for NativeDelivery {
    fn drop(&mut self) {
        self.state.borrow_mut().native_documents.remove(&self.id);
    }
}
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}
const KINDS: &[BufferKind] = &[
    BufferKind::Header,
    BufferKind::Status,
    BufferKind::Agents,
    BufferKind::Conversation,
    BufferKind::Tasks,
    BufferKind::Inbox,
    BufferKind::Runtime,
    BufferKind::Tools,
    BufferKind::Diff,
    BufferKind::Summary,
    BufferKind::Prompt,
    BufferKind::Buffers,
    BufferKind::Palette,
];
#[cfg(test)]
mod contract_tests {
    use super::*;
    use composition_compat::{Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn generated_content_and_source_keep_previous_wire_contracts() {
        let source_id = InterfaceId {
            namespace: "ui".into(),
            name: "content_source".into(),
            major: 1,
        };
        let source = Contract {
            interface: source_id.clone(),
            types: BTreeMap::new(),
            methods: BTreeMap::from([
                (
                    "read".into(),
                    Method {
                        arguments: vec![Shape::String],
                        output: Shape::String,
                    },
                ),
                (
                    "cancelled".into(),
                    Method {
                        arguments: vec![],
                        output: Shape::Null,
                    },
                ),
            ]),
        };
        assert_eq!(
            ContentSource::contract().fingerprint().unwrap(),
            source.fingerprint().unwrap()
        );
        for (kind, name) in [
            (BufferKind::Conversation, "content_conversation"),
            (BufferKind::Palette, "content_palette"),
        ] {
            let previous = Contract {
                interface: InterfaceId {
                    namespace: "ui".into(),
                    name: name.into(),
                    major: 1,
                },
                types: BTreeMap::new(),
                methods: BTreeMap::from([(
                    "project".into(),
                    Method {
                        arguments: vec![Shape::String, Shape::Object(source_id.clone())],
                        output: Shape::String,
                    },
                )]),
            };
            assert_eq!(
                contract(kind).fingerprint().unwrap(),
                previous.fingerprint().unwrap()
            );
        }
    }
}
pub fn interface(kind: BufferKind) -> String {
    format!("ui.content_{}/v1", format!("{kind:?}").to_ascii_lowercase())
}
pub fn buffer_key(kind: BufferKind, agent: Option<next_agent::Id>) -> String {
    format!(
        "builtin.{}.{}",
        format!("{kind:?}").to_ascii_lowercase(),
        agent.unwrap_or(0)
    )
}
fn id(name: &str) -> InterfaceId {
    InterfaceId {
        namespace: "ui".into(),
        name: name.into(),
        major: 1,
    }
}
pub fn contract(kind: BufferKind) -> Contract {
    ContentProvider::contract_at(id(&format!(
        "content_{}",
        format!("{kind:?}").to_ascii_lowercase()
    )))
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContentRequest {
    pub buffer: u64,
    pub agent: Option<next_agent::Id>,
    pub revision: u64,
    pub kind: String,
    pub query: String,
}
#[derive(serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Read {
    section: String,
    id: Option<next_agent::Id>,
    offset: usize,
    limit: usize,
}
impl Default for Read {
    fn default() -> Self {
        Self {
            section: "agents".into(),
            id: None,
            offset: 0,
            limit: 20,
        }
    }
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::Script(error.to_string())
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("内容组件调用失败：{error}"))
}
pub(super) async fn install(
    application: &Application,
    root: &GuestContext,
    state: Rc<RefCell<Ui>>,
) -> Result<()> {
    for &kind in KINDS {
        let state = state.clone();
        application
            .provide_in(
                root,
                contract(kind),
                vec![
                    super::desktop::DESKTOP.into(),
                    super::appearance::HIGHLIGHTS.into(),
                ],
                move |owner, executor| {
                    let state = state.clone();
                    Box::pin(async move {
                        declare_content_groups(&owner).await?;
                        let desktop = owner.require_object(super::desktop::DESKTOP).await?;
                        let desktop =
                            super::desktop_service::DesktopApiClient::new(desktop, owner.clone())?;
                        let cleanup = executor.endpoint(move |_, _| {
                            let desktop = desktop.clone();
                            Box::pin(async move {
                                Ok(Effect::new(
                                    Wire::Null,
                                    Box::new(move |context| {
                                        Box::pin(async move {
                                            desktop.in_context(context).detach().await?;
                                            Ok(())
                                        })
                                    }),
                                ))
                            })
                        })?;
                        owner.invoke(cleanup, Wire::Null).await?;
                        let identity = owner.identity();
                        Rc::new(ContentProvider {
                            state,
                            kind,
                            identity,
                        })
                        .export_owned(
                            &executor,
                            owner.core_owner(),
                            contract(kind).interface,
                        )
                    })
                },
            )
            .await
            .map_err(bridge)?;
    }
    Ok(())
}
async fn declare_content_groups(owner: &GuestContext) -> composition_compat::Result<()> {
    let names = [
        "ui.text",
        "ui.surface",
        "ui.title",
        "ui.accent",
        "ui.muted",
        "ui.selected",
        "user.surface",
        "tool.surface",
        "tool.title",
        "tool.error",
        "diagnostic.error",
        "diagnostic.warning",
        "markdown.code",
        "markdown.heading",
        "markdown.link",
        "diff.header",
        "diff.add",
        "syntax.keyword",
        "syntax.string",
        "syntax.comment",
        "syntax.function",
        "syntax.type",
        "syntax.number",
        "syntax.constant",
        "syntax.operator",
        "syntax.property",
        "syntax.variable",
        "syntax.punctuation",
        "syntax.plain",
        "text.bold",
        "text.dim",
        "text.italic",
        "text.underline",
        "text.reverse",
        "text.strike",
    ];
    let declarations = names
        .into_iter()
        .map(|name| crate::scene::highlight::Declaration {
            name: name.into(),
            purpose: format!("内置内容语义：{name}"),
        })
        .collect::<Vec<_>>();
    let directory = owner.require_object(super::appearance::HIGHLIGHTS).await?;
    let directory = super::appearance::HighlightsServiceClient::new(directory, owner.clone())?;
    let input = serde_json::to_string(&declarations).map_err(foreign)?;
    directory.declare(input).await?;
    Ok(())
}
fn read(state: &Ui, request: Read) -> Result<serde_json::Value> {
    if request.limit == 0 || request.limit > 100 {
        return Err(Error::InvalidArguments("内容读取limit必须为1..100".into()));
    }
    let page = |values: Vec<serde_json::Value>| {
        serde_json::Value::Array(
            values
                .into_iter()
                .skip(request.offset)
                .take(request.limit)
                .collect(),
        )
    };
    match request.section.as_str() {
        "agents" => Ok(page(
            state
                .snapshot
                .agents
                .values()
                .map(serde_json::to_value)
                .collect::<std::result::Result<Vec<_>, _>>()?,
        )),
        "tasks" => Ok(page(
            state
                .snapshot
                .tasks
                .values()
                .map(serde_json::to_value)
                .collect::<std::result::Result<Vec<_>, _>>()?,
        )),
        "inbox" => Ok(page(
            state
                .snapshot
                .interactions
                .values()
                .filter(|interaction| !interaction.expired && interaction.answer.is_none())
                .map(serde_json::to_value)
                .collect::<std::result::Result<Vec<_>, _>>()?,
        )),
        "messages" => {
            let agent = request
                .id
                .or_else(|| state.agent().map(|agent| agent.id))
                .ok_or_else(|| Error::Unknown("agent".into()))?;
            let agent = state
                .snapshot
                .agents
                .get(&agent)
                .ok_or_else(|| Error::Unknown("agent".into()))?;
            let session = &state.snapshot.sessions[&agent.session];
            Ok(serde_json::Value::Array(
                session
                    .messages
                    .iter()
                    .skip(request.offset)
                    .take(request.limit)
                    .map(serde_json::to_value)
                    .collect::<std::result::Result<_, _>>()?,
            ))
        }
        "run" => {
            let run = state
                .snapshot
                .runs
                .get(
                    &request
                        .id
                        .ok_or_else(|| Error::InvalidArguments("run需要id".into()))?,
                )
                .ok_or_else(|| Error::Unknown("run".into()))?;
            Ok(serde_json::to_value(run)?)
        }
        _ => Err(Error::InvalidArguments("未知内容读取section".into())),
    }
}
pub(super) async fn prepare(
    application: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<Ui>>,
    changes: &watch::Sender<u64>,
    width: u16,
    height: u16,
) -> Result<()> {
    let area = ratatui::layout::Rect::new(0, 0, width, height);
    let appearance = state.borrow().appearance.clone();
    if let Some(appearance) = appearance
        && let Err(error) = appearance.refresh_source(application, root).await
    {
        state.borrow_mut().message = format!("配色更新失败（保留原主题）：{error}");
    }
    crate::render::begin_prepare(&mut state.borrow_mut(), area);
    let markdown = crate::render::content::markdown_sources(&state.borrow());
    let generation = state.borrow().content_generation;
    crate::render::markdown::prepare(markdown).await?;
    crate::render::content::prepare_tools(state).await?;
    if state.borrow().content_generation != generation {
        return Ok(());
    }
    super::tool_presenters::prepare(application, root, state, changes).await?;
    let revision = *changes.borrow();
    let plans = {
        let state = state.borrow();
        state
            .desktop
            .arrange(area)
            .into_iter()
            .filter_map(|placement| {
                state
                    .desktop
                    .window(placement.window)
                    .map(|window| window.buffer)
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter_map(|id| {
                let buffer = state.desktop.buffer(id)?;
                KINDS.contains(&buffer.content.kind).then_some((
                    id,
                    buffer.content.kind,
                    buffer.content.agent,
                    buffer.revision,
                    buffer.content.query.clone(),
                    buffer.content.provider,
                ))
            })
            .collect::<Vec<_>>()
    };
    let status = application.status().await.map_err(bridge)?;
    for (buffer, kind, agent, expected, query, previous) in plans {
        if *changes.borrow() != revision {
            break;
        }
        let name = interface(kind);
        let provider = application.provider(&name).await.map_err(bridge)?;
        if previous.is_some_and(|previous| {
            Some(previous) != provider
                && status.get(previous.fiber).is_some_and(|status| {
                    status.epoch == previous.epoch
                        && !status.retired
                        && matches!(
                            status.state,
                            composition_core::FiberState::Active
                                | composition_core::FiberState::Loading
                        )
                })
        }) {
            continue;
        }
        let Some(provider) = provider else {
            offline(state, changes, buffer, "内容提供者不可用");
            continue;
        };
        let cacheable = matches!(
            kind,
            BufferKind::Conversation
                | BufferKind::Tools
                | BufferKind::Diff
                | BufferKind::Summary
                | BufferKind::Prompt
                | BufferKind::Agents
                | BufferKind::Tasks
                | BufferKind::Inbox
        );
        let generation = state.borrow().content_generation;
        if cacheable
            && state
                .borrow()
                .projection_cache
                .get(&buffer)
                .is_some_and(|stamp| stamp == &(generation, provider, query.clone()))
        {
            continue;
        }
        let cache_query = query.clone();
        let request = ContentRequest {
            buffer: buffer.0,
            agent,
            revision,
            kind: format!("{kind:?}"),
            query,
        };
        let result = tokio::time::timeout(
            Duration::from_millis(250),
            project(
                application,
                root,
                state.clone(),
                changes.clone(),
                request,
                &name,
            ),
        )
        .await
        .map_err(|_| Error::Protocol("内容提供者超过250ms绘制预算".into()))
        .and_then(|result| result);
        match result {
            Ok((document, owner)) => {
                let _pin = match owner.pin_live().await {
                    Ok(pin) => pin,
                    Err(_) => {
                        offline(state, changes, buffer, "内容提供者已退役");
                        continue;
                    }
                };
                // 等待提供者期间界面可能已更新，此时丢弃旧结果，等待下一轮重投影
                if *changes.borrow() != revision {
                    continue;
                }
                let mut state = state.borrow_mut();
                let Some(target) = state.desktop.buffer_mut(buffer) else {
                    continue;
                };
                if target.revision != expected {
                    continue;
                }
                target.content.blocks = document.blocks;
                target.content.lines = document.lines;
                target.content.items = document.items;
                target.content.pages = document.pages;
                target.content.provider = Some(owner.identity());
                target.content.offline = false;
                target.content.error = None;
                target.revision = target.revision.saturating_add(1);
                if cacheable {
                    state
                        .projection_cache
                        .insert(buffer, (generation, owner.identity(), cache_query));
                }
            }
            Err(error) => offline(state, changes, buffer, &error.to_string()),
        }
    }
    crate::render::layout_jobs::prepare(state, area).await?;
    crate::render::scene_jobs::prepare(state, area).await?;
    Ok(())
}
fn offline(state: &Rc<RefCell<Ui>>, changes: &watch::Sender<u64>, id: BufferId, error: &str) {
    let mut state = state.borrow_mut();
    let mut dirty = false;
    if let Some(buffer) = state.desktop.buffer_mut(id) {
        dirty = !buffer.content.offline || buffer.content.error.as_deref() != Some(error);
        buffer.content.offline = true;
        buffer.content.error = Some(error.into());
    }
    if dirty {
        state.message = format!("内容组件：{error}");
        super::desktop::touch(changes);
    }
}
async fn project(
    application: &Application,
    root: &GuestContext,
    state: Rc<RefCell<Ui>>,
    changes: watch::Sender<u64>,
    request: ContentRequest,
    name: &str,
) -> Result<(
    super::document::NativeDocument,
    composition_core::ActivationOwner,
)> {
    let scope = application
        .scope_in(root, "ui.content.request", vec![name.into()])
        .await
        .map_err(bridge)?;
    let token = application.cancellation().child_token();
    let cancel = CancelOnDrop(token.clone());
    let revision = request.revision;
    let state_for_delivery = state.clone();
    let source = Rc::new(ContentSource {
        state,
        changes,
        token,
        revision,
    })
    .export(&application.executor(), scope.context())
    .map_err(bridge)?;
    let result = async {
        let owner = scope.context().provider_owner(name).await.map_err(bridge)?;
        let object = scope.require(name).await.map_err(bridge)?;
        let slot = Rc::new(RefCell::new(None));
        let delivery = NativeDelivery {
            state: state_for_delivery.clone(),
            id: source.identity(),
        };
        state_for_delivery.borrow_mut().native_documents.insert(
            source.identity(),
            NativeSlot {
                owner: owner.identity(),
                document: slot.clone(),
            },
        );
        let expected = object.contract().interface.clone();
        let client =
            ContentProviderClient::new_at(object, scope.context(), expected).map_err(bridge)?;
        let output = client
            .project(
                serde_json::to_string(&request)?,
                ObjectRef::new(source).map_err(bridge)?,
            )
            .await
            .map_err(bridge)?;
        if output.len() > 8_388_608 {
            return Err(Error::InvalidOutput("内容投影超过8MiB".into()));
        }
        let local = slot.borrow_mut().take();
        drop(delivery);
        let document = if let Some(document) = local {
            document
        } else {
            serde_json::from_str::<Document>(&output)?.native()?
        };
        Ok((document, owner))
    }
    .await;
    cancel.0.cancel();
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}
