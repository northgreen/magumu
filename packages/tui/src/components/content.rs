//! 内置内容也通过独立core提供者投影；异步扩展只返回Document数据
//!
//! 投影在绘制之外完成；提交前核对界面revision、Buffer revision和提供者代次，
//! 迟到结果不能覆盖新草稿或替换后的内容。超时/退役保留已有内容并标记离线
use super::document::{Document, DocumentExt};
use crate::{BufferKind, Ui, framework::BufferId};
use composition_compat::{
    Contract, Effect, ExportObject, GuestContext, InterfaceId, ObjectRef,
    Value as Wire, component_interface,
};
use composition_host::Application;
use magumu_session_api::{Error, Result};
use std::{cell::RefCell, collections::BTreeSet, rc::Rc, time::Duration};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
struct CancelOnDrop(CancellationToken);
struct ContentSource {
    state: Rc<RefCell<Ui>>,
    changes: watch::Sender<u64>,
    token: CancellationToken,
    revision: u64,
    authority: Option<(Application, GuestContext)>,
}
#[component_interface(namespace = "ui", name = "content_source", version = 2)]
impl ContentSource {
    pub async fn cancelled(&self) -> composition_compat::Result<()> {
        self.token.cancelled().await;
        Ok(())
    }
    pub async fn read(
        &self,
        query: Read,
    ) -> composition_compat::Result<Result<ReadReply>> {
        self.check_revision()?;
        if let Some((application, root)) = &self.authority
            && matches!(query.section, Section::Messages)
        {
            let result = self.read_messages(application, root, query).await;
            self.check_revision()?;
            return Ok(result);
        }
        if let Some((application, root)) = &self.authority
            && matches!(query.section, Section::Run)
        {
            let result = self.read_run(application, root, query).await;
            self.check_revision()?;
            return Ok(result);
        }
        Ok(read(&self.state.borrow(), query))
    }
}

impl ContentSource {
    fn check_revision(&self) -> composition_compat::Result<()> {
        if self.token.is_cancelled() || *self.changes.borrow() != self.revision
        {
            return Err(foreign("内容快照已过期，正在等待刷新，请稍后重试"));
        }
        Ok(())
    }

    async fn read_run(
        &self,
        application: &Application,
        root: &GuestContext,
        query: Read,
    ) -> Result<ReadReply> {
        check_limit(query.limit)?;
        let id = run_id(query.id)?;
        let sequence = self.state.borrow().snapshot.sequence;
        super::bridge::read_run(application, root, sequence, id)
            .await
            .map(|run| ReadReply::Run(Box::new(run)))
    }

    async fn read_messages(
        &self,
        application: &Application,
        root: &GuestContext,
        query: Read,
    ) -> Result<ReadReply> {
        use magumu_session_api::control::INTERFACE;
        check_limit(query.limit)?;
        let (agent, sequence) = {
            let state = self.state.borrow();
            let agent = query
                .id
                .or_else(|| state.agent().map(|agent| agent.id))
                .ok_or_else(|| Error::Unknown("agent".into()))?;
            (agent, state.snapshot.sequence)
        };
        super::bridge::declare_refresh(application).map_err(bridge)?;
        let scope = application
            .scope_in_with_requirements(
                root,
                "ui.content.messages",
                super::bridge::refresh_requirements(),
            )
            .await
            .map_err(bridge)?;
        let result = async {
            let coordinator = scope.require(INTERFACE).await.map_err(bridge)?;
            let refresh =
                super::bridge::refresh_client(scope.context(), &coordinator)
                    .await
                    .map_err(bridge)?
                    .ok_or(Error::Recovery(
                        magumu_session_api::RecoveryError::SourceChanged,
                    ))?;
            refresh
                .messages(sequence, agent, query.offset, query.limit)
                .await
                .map_err(bridge)?
                .map(ReadReply::Messages)
        }
        .await;
        let cleanup = scope.close().await.map_err(bridge);
        result.and_then(|messages| cleanup.map(|_| messages))
    }
}
struct ContentProvider {
    state: Rc<RefCell<Ui>>,
    kind: BufferKind,
    identity: composition_core::BindingId,
    history: std::sync::Arc<std::sync::Mutex<super::document::HistoryCache>>,
    workers: std::sync::Arc<tokio::sync::Semaphore>,
    latest: RefCell<std::collections::BTreeMap<u64, CancellationToken>>,
}
#[component_interface(namespace = "ui", name = "content_template", version = 2)]
impl ContentProvider {
    pub async fn project(
        &self,
        request: ContentRequest,
        source: ObjectRef<ContentSource>,
    ) -> composition_compat::Result<Option<Document>> {
        let prompt = if self.kind == BufferKind::Prompt {
            self.prompt_projection(&request, &source).await?
        } else {
            None
        };
        let (projection, slot) = {
            let state = self.state.borrow();
            let buffer = state
                .desktop
                .buffer(BufferId(request.buffer))
                .ok_or_else(|| foreign("Buffer不存在"))?;
            if buffer.content.kind != self.kind {
                return Err(foreign("内容提供者与Buffer类型不匹配"));
            }
            let slot = state
                .native_documents
                .get(&source.object.identity())
                .filter(|slot| slot.owner == self.identity);
            // core租约获取会让出执行权；只允许读取已经准备过的同批正文。
            // 否则ready的源码回退会进入稳定历史，后续准备再也看不到缺失项。
            if let Some(slot) = slot
                && !slot.prepared.accepts(&state)
            {
                return Err(foreign("内容准备批次已过期"));
            }
            let projection = prompt.unwrap_or_else(|| {
                crate::render::project_buffer(&state, buffer.id)
            });
            let slot =
                slot.map(|slot| (slot.document.clone(), slot.cancel.clone()));
            (projection, slot)
        };
        if let Some((slot, cancel)) = slot {
            let history = self.kind == BufferKind::Conversation;
            // 同目标只留下最新等待项；旧运行批次按块退出，名额仍由真实工作持有。
            self.latest.borrow_mut().retain(|id, token| {
                let live =
                    self.state.borrow().desktop.buffer(BufferId(*id)).is_some();
                if !live {
                    token.cancel();
                }
                live
            });
            if let Some(previous) = self
                .latest
                .borrow_mut()
                .insert(request.buffer, cancel.clone())
            {
                previous.cancel();
            }
            // 名额由真实计算持有，外层超时只取消，不能提前启动下一份扫描。
            let permit = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    *slot.borrow_mut() = Some(Err(Error::Cancelled));
                    return Ok(None);
                }
                permit = self.workers.clone().acquire_owned() => {
                    permit.map_err(foreign)?
                },
            };
            let cache = self.history.clone();
            let job = source.object.identity();
            let document = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                tracing::debug!(
                    target: "magumu_perf", job, "native_capture_started"
                );
                let result = if history {
                    cache
                        .lock()
                        .expect("history cache")
                        .capture(projection, &cancel)
                } else if cancel.is_cancelled() {
                    Err(Error::Cancelled)
                } else {
                    super::document::NativeDocument::capture(projection)
                };
                tracing::debug!(
                    target: "magumu_perf",
                    job,
                    cancelled = cancel.is_cancelled(),
                    success = result.is_ok(),
                    "native_capture_finished"
                );
                result
            })
            .await
            .map_err(foreign)?;
            *slot.borrow_mut() = Some(document);
            return Ok(None);
        }
        let output = tokio::task::spawn_blocking(move || {
            let document = Document::capture(projection);
            document.check_payload()?;
            Ok::<_, Error>(document)
        })
        .await
        .map_err(foreign)?
        .map_err(foreign)?;
        Ok(Some(output))
    }
}
impl ContentProvider {
    async fn prompt_projection(
        &self,
        request: &ContentRequest,
        source: &ObjectRef<ContentSource>,
    ) -> composition_compat::Result<Option<crate::render::content::Projection>>
    {
        let Some(context) = composition_compat::active_context() else {
            return Ok(None);
        };
        let (run, role) = {
            let state = self.state.borrow();
            let Some(agent) =
                request.agent.and_then(|id| state.snapshot.agents.get(&id))
            else {
                return Ok(None);
            };
            let run = state
                .snapshot
                .runs
                .iter()
                .rev()
                .find(|(_, run)| run.agent == agent.id)
                .map(|(&id, _)| id);
            let role =
                crate::render::content::prompt_role(&state.snapshot, agent);
            (run, role)
        };
        let reader = ContentSourceClient::new(source.object.clone(), context)?;
        let observed = match run {
            Some(id) => {
                match reader
                    .read(Read {
                        section: Section::Run,
                        id: Some(id),
                        offset: 0,
                        limit: 1,
                    })
                    .await?
                    .map_err(foreign)?
                {
                    ReadReply::Run(record) => Some(record),
                    _ => return Err(foreign("Run详情返回了不同的内容类型")),
                }
            }
            None => None,
        };
        let projection = tokio::task::spawn_blocking(move || {
            crate::render::content::prompt_projection(role, observed.as_deref())
        })
        .await
        .map_err(foreign)?;
        Ok(Some(projection))
    }
}

// 同进程内置提供者仍经core调用，以一次性请求槽交付；插件直接返回严格Document DTO
struct NativeDelivery {
    state: Rc<RefCell<Ui>>,
    id: u64,
}
pub(crate) struct NativeSlot {
    pub owner: composition_core::BindingId,
    pub document: Rc<RefCell<Option<Result<super::document::NativeDocument>>>>,
    prepared: PreparedContent,
    cancel: CancellationToken,
}
struct PreparedContent {
    generation: u64,
    preparation: crate::diagram::Preparation,
}
impl PreparedContent {
    fn accepts(&self, state: &Ui) -> bool {
        state.content_generation == self.generation
            && self.preparation.accepts()
    }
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
    BufferKind::Mail,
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
        let mut source = Contract {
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
        use composition_compat::ComponentValue;
        source.interface.major = 2;
        source.methods.get_mut("read").unwrap().arguments =
            vec![Read::shape(&mut source.types)];
        source.methods.get_mut("read").unwrap().output =
            Result::<ReadReply>::shape(&mut source.types);
        assert_eq!(
            ContentSource::contract().fingerprint().unwrap(),
            source.fingerprint().unwrap()
        );
        for (kind, name) in [
            (BufferKind::Conversation, "content_conversation"),
            (BufferKind::Mail, "content_mail"),
            (BufferKind::Palette, "content_palette"),
        ] {
            let mut previous = Contract {
                interface: InterfaceId {
                    namespace: "ui".into(),
                    name: name.into(),
                    major: 1,
                },
                types: BTreeMap::new(),
                methods: BTreeMap::from([(
                    "project".into(),
                    Method {
                        arguments: vec![
                            Shape::String,
                            Shape::Object(source_id.clone()),
                        ],
                        output: Shape::String,
                    },
                )]),
            };
            previous.interface.major = 2;
            previous.methods.get_mut("project").unwrap().arguments = vec![
                ContentRequest::shape(&mut previous.types),
                Shape::Object(source.interface.clone()),
            ];
            previous.methods.get_mut("project").unwrap().output =
                Option::<Document>::shape(&mut previous.types);
            assert_eq!(
                contract(kind).fingerprint().unwrap(),
                previous.fingerprint().unwrap()
            );
        }
    }
}
/// 返回指定内置内容类别的稳定v2接口名
pub fn interface(kind: BufferKind) -> String {
    format!("ui.content_{}/v2", format!("{kind:?}").to_ascii_lowercase())
}
/// 构造内置Buffer语义键；无agent使用0，不代表授权身份
pub fn buffer_key(
    kind: BufferKind,
    agent: Option<magumu_session_api::Id>,
) -> String {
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
        major: 2,
    }
}
/// 为指定内容类别生成相同方法形状、不同接口身份的契约
pub fn contract(kind: BufferKind) -> Contract {
    ContentProvider::contract_at(id(&format!(
        "content_{}",
        format!("{kind:?}").to_ascii_lowercase()
    )))
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.content.request", version = 3)]
/// 一次固定Buffer版本的内容投影请求，不包含窗口宽度或主题
pub struct ContentRequest {
    /// 原内容数值身份
    pub buffer: u64,
    /// 关联agent，None为共享内容
    pub agent: Option<magumu_session_api::Id>,
    /// 请求起点的Buffer版本
    pub revision: u64,
    /// 内置内容类型
    pub kind: BufferKind,
    /// 用户筛选数据，不能解释为权限或ToolRef
    pub query: String,
    /// 宿主固定的历史工具身份
    pub tool_reference: Option<super::document::ToolRef>,
}
#[derive(serde::Deserialize, composition_compat::ComponentValue)]
#[component_value(name = "ui.content.read", version = 2)]
#[serde(default, deny_unknown_fields)]
/// 从本次内容快照读取有限原始记录；先skip/take再clone，避免复制完整历史
pub struct Read {
    /// 读取的数据集合
    pub section: Section,
    /// 集合所需的agent或Run身份
    pub id: Option<magumu_session_api::Id>,
    /// 零起点记录偏移，不是字节偏移
    pub offset: usize,
    /// 最大记录数，实际读取受该section上限约束
    pub limit: usize,
}
#[derive(
    Clone, Copy, serde::Deserialize, composition_compat::ComponentValue,
)]
#[component_value(name = "ui.content.section", version = 2)]
/// 内容源可读取的业务快照分区
pub enum Section {
    /// agent目录
    Agents,
    /// 任务目录
    Tasks,
    /// 授权和提问收件箱
    Inbox,
    /// 指定agent的消息历史
    Messages,
    /// 指定Run
    Run,
}
/// 与Read.section对应的拥有型结果；不携带可变运行时能力
pub enum ReadReply {
    /// 有限agent记录
    Agents(Vec<magumu_session_api::Agent>),
    /// 有限任务记录
    Tasks(Vec<magumu_session_api::Task>),
    /// 有限交互记录
    Inbox(Vec<magumu_session_api::Interaction>),
    /// 有限消息原文
    Messages(Vec<magumu_session_api::Message>),
    /// 单个Run快照
    Run(Box<magumu_session_api::Run>),
}
impl Default for Read {
    fn default() -> Self {
        Self {
            section: Section::Agents,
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
        application
            .install_in::<ContentAssembly>(
                root,
                ContentAssemblyInputs {
                    state: state.clone(),
                    kind,
                    descriptor: contract(kind),
                },
            )
            .await
            .map_err(bridge)?;
    }
    Ok(())
}
#[derive(composition_host::Component)]
#[component(
    contracts=vec![inputs.descriptor.clone()],
    initialize=initialize_content,
    exports=export_content,
)]
struct ContentAssembly {
    #[inject]
    desktop: super::desktop_service::DesktopApiClient,
    #[inject]
    highlights: super::appearance::HighlightsServiceClient,
    #[input]
    state: Rc<RefCell<Ui>>,
    #[input]
    kind: BufferKind,
    #[input]
    descriptor: Contract,
}
async fn initialize_content(
    instance: ContentAssembly,
    owner: GuestContext,
    executor: composition_compat::LocalExecutor,
) -> composition_compat::Result<ContentAssembly> {
    declare_content_groups(&instance.highlights).await?;
    let desktop = instance.desktop.clone();
    let cleanup = executor.endpoint(move |_, _| {
        let desktop = desktop.clone();
        Box::pin(async move {
            Ok(Effect::new(
                Wire::Null,
                Box::new(move |context| {
                    Box::pin(detach_content(desktop, context))
                }),
            ))
        })
    })?;
    owner.invoke(cleanup, Wire::Null).await?;
    Ok(instance)
}
async fn detach_content(
    desktop: super::desktop_service::DesktopApiClient,
    context: GuestContext,
) -> composition_compat::Result<()> {
    desktop.in_context(context).detach().await
}
fn export_content(
    instance: Rc<ContentAssembly>,
    owner: GuestContext,
    executor: composition_compat::LocalExecutor,
) -> composition_compat::Result<Vec<composition_compat::Object>> {
    let provider = Rc::new(ContentProvider {
        state: instance.state.clone(),
        kind: instance.kind,
        identity: owner.identity(),
        history: Default::default(),
        workers: std::sync::Arc::new(tokio::sync::Semaphore::new(1)),
        latest: RefCell::new(Default::default()),
    });
    Ok(vec![provider.export_owned(
        &executor,
        owner.core_owner(),
        instance.descriptor.interface.clone(),
    )?])
}
async fn declare_content_groups(
    directory: &super::appearance::HighlightsServiceClient,
) -> composition_compat::Result<()> {
    let names = [
        "ui.text",
        "ui.surface",
        "command.surface",
        "command.input",
        "execution.feedback",
        "ui.title",
        "ui.accent",
        "ui.muted",
        "ui.backdrop",
        "ui.topbar",
        "ui.statusbar",
        "ui.mode",
        "ui.selected",
        "sidebar.selected",
        "buffer_tab.active",
        "buffer_tab.inactive",
        "sidebar.idle",
        "sidebar.waiting",
        "user.surface",
        "tool.surface",
        "tool.title",
        "tool.error",
        "diagnostic.error",
        "diagnostic.warning",
        "markdown.code",
        "markdown.heading",
        "markdown.link",
        "diagram.text",
        "diagram.source",
        "diagram.error",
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
    directory.declare(declarations).await?;
    Ok(())
}
fn check_limit(limit: usize) -> Result<()> {
    if limit == 0 || limit > 100 {
        return Err(Error::InvalidArguments(
            "内容读取limit必须为1..100".into(),
        ));
    }
    Ok(())
}

fn read_session_messages(
    snapshot: &magumu_session_api::Snapshot,
    agent: magumu_session_api::Id,
    offset: usize,
    limit: usize,
) -> Result<ReadReply> {
    let agent = snapshot
        .agents
        .get(&agent)
        .ok_or_else(|| Error::Unknown("agent".into()))?;
    let session = snapshot
        .sessions
        .get(&agent.session)
        .ok_or_else(|| Error::Unknown("session".into()))?;
    Ok(ReadReply::Messages(
        session
            .messages
            .iter()
            .skip(offset)
            .take(limit)
            .cloned()
            .collect(),
    ))
}

fn run_id(
    id: Option<magumu_session_api::Id>,
) -> Result<magumu_session_api::Id> {
    id.ok_or_else(|| Error::InvalidArguments("run需要id".into()))
}

fn read(state: &Ui, request: Read) -> Result<ReadReply> {
    check_limit(request.limit)?;
    match request.section {
        Section::Agents => Ok(ReadReply::Agents(
            state
                .snapshot
                .agents
                .values()
                .skip(request.offset)
                .take(request.limit)
                .cloned()
                .collect(),
        )),
        Section::Tasks => Ok(ReadReply::Tasks(
            state
                .snapshot
                .tasks
                .values()
                .skip(request.offset)
                .take(request.limit)
                .cloned()
                .collect(),
        )),
        Section::Inbox => Ok(ReadReply::Inbox(
            state
                .snapshot
                .interactions
                .values()
                .filter(|interaction| {
                    !interaction.expired && interaction.answer.is_none()
                })
                .skip(request.offset)
                .take(request.limit)
                .cloned()
                .collect(),
        )),
        Section::Messages => {
            let agent = request
                .id
                .or_else(|| state.agent().map(|agent| agent.id))
                .ok_or_else(|| Error::Unknown("agent".into()))?;
            read_session_messages(
                &state.snapshot,
                agent,
                request.offset,
                request.limit,
            )
        }
        Section::Run => {
            let run = state
                .snapshot
                .runs
                .get(&run_id(request.id)?)
                .ok_or_else(|| Error::Unknown("run".into()))?;
            Ok(ReadReply::Run(Box::new(run.clone())))
        }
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
    state.borrow_mut().sync_localization()?;
    let appearance = state.borrow().appearance.clone();
    if let Some(appearance) = appearance
        && let Err(error) = appearance.refresh_source(application, root).await
    {
        state.borrow_mut().notify(
            crate::notifications::Level::Error,
            format!("配色更新失败（保留原主题）：{error}"),
        );
    }
    crate::render::begin_prepare(&mut state.borrow_mut(), area);
    // 工具展示会推进正文generation；先完成依赖，再捕获Markdown投影批次。
    // 本轮产生的卡片必须随正文一起提交，不能把自己的准备结果当成外部失效。
    crate::render::content::prepare_tools(state).await?;
    super::tool_presenters::prepare(application, root, state, changes).await?;
    let markdown = crate::render::content::markdown_sources(&state.borrow());
    let generation = state.borrow().content_generation;
    // 批次租约保护大正文和本批被淘汰的结果；结束投影即释放，不残留在全局缓存
    let source_detail = state.borrow().diagram_source_detail;
    let preparation = crate::diagram::Preparation::new(
        state.borrow().diagram_preparation.clone(),
    );
    let _markdown = crate::diagram::prepare_markdown(
        application,
        root,
        markdown,
        source_detail,
        preparation.clone(),
    )
    .await?;
    if !preparation.accepts() {
        return Ok(());
    }
    if state.borrow().content_generation != generation {
        return Ok(());
    }
    let revision = *changes.borrow();
    let mut plans = {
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
    // 首批正文优先；后续从上次尝试的下一项续跑，避免失效批次饿死队尾。
    plans.sort_by_key(|(_, kind, ..)| {
        matches!(
            kind,
            BufferKind::Header | BufferKind::Status | BufferKind::Agents
        )
    });
    if let Some(resume) = state.borrow().content_resume
        && let Some(start) = plans.iter().position(|plan| plan.0 == resume)
    {
        plans.rotate_left(start);
    }
    let status = application.status().await.map_err(bridge)?;
    for (index, (buffer, kind, agent, expected, query, previous)) in
        plans.iter().cloned().enumerate()
    {
        if *changes.borrow() != revision
            || state.borrow().content_generation != generation
            || !preparation.accepts()
        {
            break;
        }
        if kind == BufferKind::Conversation
            && super::history_pages::pending(&state.borrow(), buffer)
        {
            continue;
        }
        // provider查询也会让出执行权；失效或跳过本项均保留下一项的机会。
        state.borrow_mut().content_resume =
            Some(plans[(index + 1) % plans.len()].0);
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
                | BufferKind::Mail
                | BufferKind::Tools
                | BufferKind::Diff
                | BufferKind::Summary
                | BufferKind::Prompt
                | BufferKind::Agents
                | BufferKind::Tasks
                | BufferKind::Inbox
        );
        let projection_generation = if kind == BufferKind::Agents {
            state.borrow_mut().sidebar_generation()
        } else {
            generation
        };
        if cacheable
            && state.borrow().projection_cache.get(&buffer).is_some_and(
                |stamp| {
                    stamp == &(projection_generation, provider, query.clone())
                },
            )
        {
            continue;
        }
        let cache_query = query.clone();
        let request = ContentRequest {
            buffer: buffer.0,
            agent,
            revision,
            kind,
            query,
            tool_reference: state
                .borrow()
                .desktop
                .buffer(buffer)
                .and_then(|buffer| buffer.content.tool_reference.clone()),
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
                PreparedContent {
                    generation,
                    preparation: preparation.clone(),
                },
            ),
        )
        .await
        .map_err(|_| Error::Protocol("内容提供者超过250ms绘制预算".into()))
        .and_then(|result| result);
        // 过期批次既不能提交文档，也不能把新快照标成内容提供者故障。
        if state.borrow().content_generation != generation
            || !preparation.accepts()
        {
            return Ok(());
        }
        match result {
            Ok((mut document, owner)) => {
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
                if state
                    .desktop
                    .buffer(buffer)
                    .is_none_or(|b| b.revision != expected)
                {
                    continue;
                }
                crate::workspace::buffers::preserve_selection(
                    &mut state,
                    buffer,
                    &mut document.items,
                );
                let Some(target) = state.desktop.buffer_mut(buffer) else {
                    continue;
                };
                if target.revision != expected {
                    continue;
                }
                // chrome每次Prepare读取动态状态，但纯配色刷新不能制造正文revision
                if matches!(
                    kind,
                    BufferKind::Header
                        | BufferKind::Status
                        | BufferKind::Agents
                ) && target.content.lines == document.lines
                    && target.content.blocks.is_empty()
                    && document.blocks.is_empty()
                    && target.content.items == document.items
                    && target.content.pages == document.pages
                    && target.content.provider == Some(owner.identity())
                    && !target.content.offline
                {
                    if cacheable {
                        state.projection_cache.insert(
                            buffer,
                            (
                                projection_generation,
                                owner.identity(),
                                cache_query,
                            ),
                        );
                    }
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
                let document_revision = target.revision;
                if kind == BufferKind::Conversation {
                    super::history_pages::projected(
                        &mut state,
                        buffer,
                        document_revision,
                    );
                }
                if cacheable {
                    state.projection_cache.insert(
                        buffer,
                        (projection_generation, owner.identity(), cache_query),
                    );
                }
            }
            Err(error) => offline(state, changes, buffer, &error.to_string()),
        }
    }
    crate::render::layout_jobs::prepare(&application.compute(), state, area)
        .await?;
    crate::render::scene_jobs::prepare(&application.compute(), state, area)
        .await?;
    Ok(())
}
fn offline(
    state: &Rc<RefCell<Ui>>,
    changes: &watch::Sender<u64>,
    id: BufferId,
    error: &str,
) {
    let mut state = state.borrow_mut();
    let mut dirty = false;
    if let Some(buffer) = state.desktop.buffer_mut(id) {
        dirty = !buffer.content.offline
            || buffer.content.error.as_deref() != Some(error);
        buffer.content.offline = true;
        buffer.content.error = Some(error.into());
    }
    if dirty {
        state.notify(
            crate::notifications::Level::Error,
            format!("内容组件：{error}"),
        );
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
    prepared: PreparedContent,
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
        token: token.clone(),
        revision,
        authority: Some((application.clone(), root.clone())),
    })
    .export(&application.executor(), scope.context())
    .map_err(bridge)?;
    let result = async {
        let owner =
            scope.context().provider_owner(name).await.map_err(bridge)?;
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
                prepared,
                cancel: token.clone(),
            },
        );
        let expected = object.contract().interface.clone();
        let client =
            ContentProviderClient::new_at(object, scope.context(), expected)
                .map_err(bridge)?;
        let output = client
            .project(request, ObjectRef::new(source).map_err(bridge)?)
            .await
            .map_err(bridge)?;
        let local = slot.borrow_mut().take();
        drop(delivery);
        let document = if let Some(document) = local {
            document?
        } else {
            output
                .ok_or_else(|| {
                    Error::InvalidOutput(
                        "外部内容提供者没有返回Document".into(),
                    )
                })?
                .native()?
        };
        Ok((document, owner))
    }
    .await;
    cancel.0.cancel();
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}

#[cfg(test)]
#[path = "content/preparation_tests.rs"]
mod preparation_tests;
