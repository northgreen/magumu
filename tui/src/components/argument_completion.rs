//! 后台目录候选只发布数据，不接受编辑或执行；返回和接受均复核原目标
use crate::{
    Ui,
    command_syntax::{
        ArgumentKind, Entity, ParameterContext, PathBase, tokenize,
    },
};
use composition_compat::GuestContext;
use composition_host::Application;
use magumu_session_api::{Error, Result, components::path_catalog as paths};
use std::{cell::RefCell, path::PathBuf, rc::Rc};

#[derive(Clone, PartialEq, Eq)]
struct Plan {
    text: String,
    cursor: usize,
    window: crate::framework::WindowId,
    buffer: crate::framework::BufferId,
    revision: u64,
    agent: Option<(u64, u64, String, PathBuf)>,
    command: Option<(String, u64)>,
    context: ParameterContext,
    base: PathBuf,
    confined: bool,
    directories: bool,
    extensions: Vec<String>,
    attachment: bool,
    entity: Option<Entity>,
}
/// 窗口局部路径结果；完整捕获身份用于接受时复核
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Projection {
    plan: Plan,
    pub entries: Vec<paths::Entry>,
    pub values: Vec<super::command_registry::CompleteValue>,
    identity: Vec<magumu_session_api::components::model_directory::Entry>,
    expires: std::time::Instant,
}
impl Projection {
    /// 仅原文本/光标目标可读取；Window/revision由调度入口另行复核
    pub fn matches(&self, text: &str, cursor: usize) -> bool {
        self.plan.text == text && self.plan.cursor == cursor
    }
    pub fn context(&self) -> &ParameterContext {
        &self.plan.context
    }
    pub fn attachment(&self) -> bool {
        self.plan.attachment
    }
}
impl Plan {
    fn capture(ui: &Ui) -> Option<Self> {
        if ui.focused_kind() != Some(crate::BufferKind::Editor) {
            return None;
        }
        let window = ui.desktop.focused()?;
        let buffer = ui.desktop.window(window)?.buffer;
        let revision = ui.desktop.buffer(buffer)?.revision;
        let pane = ui.pane_ref()?;
        let editor = &pane.editor;
        if !pane.completion.allows_query(editor) {
            return None;
        }
        if (!editor.text.starts_with('/') && !editor.text.contains('@'))
            || (editor.text.starts_with('/')
                && !editor.text.contains(char::is_whitespace))
        {
            return None;
        }
        let text = editor.text.clone();
        let cursor = editor.cursor;
        let agent = ui
            .agent()
            .map(|a| (a.id, a.revision, a.role.clone(), a.workspace.clone()));
        let (
            command,
            context,
            base,
            confined,
            directories,
            extensions,
            attachment,
            entity,
        ) = if text.starts_with('/') {
            let tokens = tokenize(&text);
            let name = &tokens.first()?.value;
            let command = ui.commands.iter().find(|c| &c.name == name)?;
            let context = command.syntax.locate(&text, cursor)?;
            let selected = context.kinds.iter().find_map(|kind| {
                if let ArgumentKind::Path {
                    base,
                    directories,
                    extensions,
                } = kind
                {
                    let source = (*base == PathBase::Configuration)
                        .then(|| Entity::Custom("configuration-path".into()));
                    Some((
                        base.clone(),
                        *directories,
                        extensions.clone(),
                        source,
                    ))
                } else if let ArgumentKind::Entity(
                    entity @ (Entity::Model
                    | Entity::Theme
                    | Entity::HighlightGroup
                    | Entity::Component
                    | Entity::Custom(_)),
                ) = kind
                {
                    Some((PathBase::Cwd, false, vec![], Some(entity.clone())))
                } else {
                    None
                }
            })?;
            let (base, directories, extensions, entity) = selected;
            let (base, confined) = match base {
                PathBase::Cwd => (std::env::current_dir().ok()?, false),
                PathBase::AgentWorkspace => {
                    (ui.agent()?.workspace.clone(), true)
                }
                // 配置来源由命令自己的补全器解释，不借用宿主路径目录。
                PathBase::Configuration => {
                    (std::env::current_dir().ok()?, false)
                }
            };
            (
                Some((command.name.clone(), command.generation)),
                context,
                base,
                confined,
                directories,
                extensions,
                false,
                entity,
            )
        } else {
            if text.contains('\n') || !text.is_char_boundary(cursor) {
                return None;
            }
            let token = tokenize(&text).into_iter().find(|token| {
                token.range.start <= cursor && cursor <= token.range.end
            })?;
            let prefix = tokenize(&text[token.range.start..cursor])
                .first()?
                .value
                .strip_prefix('@')?
                .to_owned();
            let context = ParameterContext {
                id: "附件".into(),
                range: token.range,
                prefix,
                cursor,
                kinds: vec![],
                preceding: vec![],
            };
            (
                None,
                context,
                ui.agent()?.workspace.clone(),
                true,
                false,
                vec![],
                true,
                None,
            )
        };
        Some(Self {
            text,
            cursor,
            window,
            buffer,
            revision,
            agent,
            command,
            context,
            base,
            confined,
            directories,
            extensions,
            attachment,
            entity,
        })
    }
}
/// 本地失效检查，不读磁盘、不查服务；动态目标改变立即清除旧路径
pub(crate) fn invalidate(ui: &mut Ui) {
    let Some(projection) =
        ui.pane_ref().and_then(|pane| pane.completion.path.as_ref())
    else {
        return;
    };
    if Plan::capture(ui).as_ref() != Some(&projection.plan) {
        ui.pane().completion.path = None;
    }
}
/// 只安排一个后台扫描；已有调用排空后，下一Prepare计算最新草稿
pub(crate) fn schedule(
    app: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<Ui>>,
    changes: &tokio::sync::watch::Sender<u64>,
) {
    invalidate(&mut state.borrow_mut());
    let Some(plan) = Plan::capture(&state.borrow()) else {
        return;
    };
    let directory = state.borrow().action_directory.clone();
    if state
        .borrow()
        .pane_ref()
        .and_then(|pane| pane.completion.path.as_ref())
        .is_some_and(|projection| {
            projection.plan == plan
                && projection.expires > std::time::Instant::now()
        })
    {
        return;
    }
    let key = "host.argument_completion";
    if directory
        .tasks
        .borrow()
        .get(key)
        .is_some_and(|task| !task.is_finished())
    {
        return;
    }
    let app = app.clone();
    let root = root.clone();
    let state = state.clone();
    let changes = changes.clone();
    let task = tokio::task::spawn_local(async move {
        let output = project(&app, &root, &plan).await;
        if Plan::capture(&state.borrow()).as_ref() != Some(&plan) {
            return;
        }
        let (entries, values, identity) = output.unwrap_or_default();
        // 失败也缓存为空结果，不按帧反复扫描同一失败目录。
        state.borrow_mut().pane().completion.path = Some(Projection {
            plan,
            entries,
            values,
            identity,
            expires: std::time::Instant::now()
                + std::time::Duration::from_millis(500),
        });
        super::desktop::touch(&changes);
    });
    directory.tasks.borrow_mut().insert(key.into(), task);
}
async fn list(
    app: &Application,
    root: &GuestContext,
    plan: &Plan,
) -> Result<paths::Page> {
    let scope = app
        .scope_in(root, "ui.argument_paths", vec![paths::INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(paths::INTERFACE).await.map_err(bridge)?;
        paths::PathCatalogClient::new(object, scope.context())
            .map_err(bridge)?
            .list(paths::Query {
                base: plan.base.clone().into(),
                prefix: plan.context.prefix.clone(),
                confined: plan.confined,
                directories: plan.directories,
                extensions: plan.extensions.clone(),
            })
            .await
            .map_err(bridge)?
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(error.to_string())
}

type Output = (
    Vec<paths::Entry>,
    Vec<super::command_registry::CompleteValue>,
    Vec<magumu_session_api::components::model_directory::Entry>,
);
/// 停止输入调度后先排空查询，再退役它依赖的命令目录。
/// 不能依赖目录自身的 undo 去取消外部查询：依赖租约会阻止目录进入 undo。
pub(super) async fn drain(state: &Rc<RefCell<Ui>>) -> Result<()> {
    let directory = state.borrow().action_directory.clone();
    let task = directory
        .tasks
        .borrow_mut()
        .remove("host.argument_completion");
    if let Some(task) = task {
        task.await.map_err(|error| {
            Error::Protocol(format!("参数查询退出失败：{error}"))
        })?;
    }
    Ok(())
}

async fn project(
    app: &Application,
    root: &GuestContext,
    plan: &Plan,
) -> Result<Output> {
    let Some(entity) = &plan.entity else {
        return list(app, root, plan)
            .await
            .map(|page| (page.entries, vec![], vec![]));
    };
    use super::command_registry as registry;
    use magumu_session_api::components::model_directory as models;
    let interface = if *entity == Entity::Model {
        models::INTERFACE
    } else {
        registry::INTERFACE
    };
    let scope = app
        .scope_in(root, "ui.argument_values", vec![interface.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(interface).await.map_err(bridge)?;
        if *entity == Entity::Model {
            let client =
                models::ModelDirectoryClient::new(object, scope.context())
                    .map_err(bridge)?;
            let entries = client.snapshot().await.map_err(bridge)?;
            let values = entries
                .iter()
                .filter(|entry| entry.alias.starts_with(&plan.context.prefix))
                .take(100)
                .map(|entry| registry::CompleteValue {
                    revision: entry.epoch,
                    value: entry.alias.clone(),
                    label: entry.alias.clone(),
                    description: "模型".into(),
                })
                .collect();
            return Ok((vec![], values, entries));
        }
        let client =
            registry::CommandDirectoryClient::new(object, scope.context())
                .map_err(bridge)?;
        let values = client
            .complete(registry::CompleteRequest {
                text: plan.text.clone(),
                cursor: plan.cursor,
                generation: plan.command.as_ref().unwrap().1,
            })
            .await
            .map_err(bridge)??;
        Ok((vec![], values, vec![]))
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}
/// 仅显式接受时复核异步源；等待期间仍可收键，迟到结果不覆盖新编辑
pub(crate) async fn accept(
    app: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<Ui>>,
) -> Result<()> {
    let projection = state
        .borrow()
        .pane_ref()
        .and_then(|pane| pane.completion.path.clone())
        .ok_or_else(|| Error::InvalidTransition("异步候选已失效".into()))?;
    let selected = state.borrow().pane_ref().unwrap().completion.selected;
    let output = project(app, root, &projection.plan).await?;
    let mut ui = state.borrow_mut();
    if Plan::capture(&ui).as_ref() != Some(&projection.plan)
        || ui
            .pane_ref()
            .is_none_or(|pane| pane.completion.selected != selected)
        || output
            != (projection.entries, projection.values, projection.identity)
    {
        ui.pane().completion.path = None;
        return Err(Error::InvalidTransition(
            "候选来源或编辑目标已变化".into(),
        ));
    }
    if crate::vim::enabled(&ui) {
        ui.pane().undo.split();
    }
    let before = ui.edit_before();
    let pane = ui.pane();
    pane.completion.accept(&mut pane.editor);
    if crate::vim::enabled(&ui) {
        crate::vim::completion::applied(&mut ui, &before);
    }
    ui.edit_after(before);
    if crate::vim::enabled(&ui) {
        ui.pane().undo.split();
    }
    Ok(())
}
