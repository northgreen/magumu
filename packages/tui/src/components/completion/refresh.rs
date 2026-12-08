//! 单名额候选任务；新草稿取消旧调用，Scope 排空后再读取最新请求。
use super::{Choice, CompletionPolicyClient, INTERFACE, Request, bridge};
use crate::{BufferKind, SlashCommand, Ui, commands::CandidateProjection};
use composition_compat::{
    ExportObject, GuestContext, LocalExecutor, Object, component_interface,
};
use composition_core::{ActivationOwner, BindingId};
use composition_host::Application;
use crossterm::event::KeyEvent;
use magumu_session_api::{Error, Result};
use std::{cell::RefCell, collections::BTreeSet, rc::Rc, time::Duration};
use tokio::sync::watch;

const TASK: &str = "host.command_completion";
const QUERY_INTERFACE: &str = "ui.completion_query/v1";

#[derive(composition_host::Component)]
#[component(contracts = vec![CompletionQueryService::contract()], exports = export_query)]
struct CompletionQuery {
    #[inject]
    policy: Option<CompletionPolicyClient>,
}

struct CompletionQueryService {
    policy: Option<CompletionPolicyClient>,
    owner: GuestContext,
}

fn export_query(
    instance: Rc<CompletionQuery>,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Vec<Object>> {
    let service = Rc::new(CompletionQueryService {
        policy: instance.policy.clone(),
        owner: owner.clone(),
    });
    Ok(vec![service.export(&executor, owner)?])
}

#[component_interface(namespace = "ui", name = "completion_query", version = 1)]
impl CompletionQueryService {
    /// 本次激活冻结可选策略；返回前保持提供者存活检查。
    pub async fn filter(
        &self,
        request: Request,
    ) -> composition_compat::Result<Result<Vec<Choice>>> {
        let Some(policy) = &self.policy else {
            return Ok(Err(Error::Protocol("候选提供者离线".into())));
        };
        let owner: ActivationOwner =
            self.owner.provider_owner(INTERFACE).await?;
        let choices = policy.filter(request).await?;
        let _pin = owner.pin_live().await?;
        Ok(choices)
    }
}

pub(super) async fn install(
    app: &Application,
    root: &GuestContext,
) -> Result<()> {
    app.install_in::<CompletionQuery>(root, CompletionQueryInputs {})
        .await
        .map_err(bridge)?;
    Ok(())
}
#[cfg(test)]
mod tests;

#[derive(Clone, PartialEq, Eq)]
struct Plan {
    window: crate::framework::WindowId,
    buffer: crate::framework::BufferId,
    revision: u64,
    text: String,
    cursor: usize,
    commands: Vec<SlashCommand>,
    provider: Option<BindingId>,
}
impl Plan {
    fn capture(ui: &Ui, provider: Option<BindingId>) -> Option<Self> {
        // 退出后的 Notice 仍经过 Control；此时只排空已有请求。
        if ui.quitting || ui.focused_kind() != Some(BufferKind::Editor) {
            return None;
        }
        let window = ui.desktop.focused()?;
        let buffer = ui.desktop.window(window)?.buffer;
        let pane = ui.pane_ref()?;
        let editor = &pane.editor;
        if !pane.completion.allows_query(editor)
            || !editor.text.starts_with('/')
            || editor.cursor != editor.text.len()
            || editor.text.chars().any(char::is_whitespace)
        {
            return None;
        }
        Some(Self {
            window,
            buffer,
            revision: ui.desktop.buffer(buffer)?.revision,
            text: editor.text.clone(),
            cursor: editor.cursor,
            commands: ui.commands.clone(),
            provider,
        })
    }
    fn request(&self) -> Request {
        Request {
            text: self.text.clone(),
            cursor: self.cursor,
            commands: self.commands.clone(),
        }
    }
}

/// 请求槽只保留最新草稿和一个待接受键，任务句柄由动作目录监管。
pub(crate) struct Refresh {
    plan: Option<Plan>,
    cancel: watch::Sender<u64>,
    pending: bool,
    key: Option<KeyEvent>,
    closed: bool,
}
impl Default for Refresh {
    fn default() -> Self {
        Self {
            plan: None,
            cancel: watch::channel(0).0,
            pending: false,
            key: None,
            closed: false,
        }
    }
}

/// 服务发现只读 core 身份；扩展计算始终交给具名后台任务。
pub(crate) async fn schedule(
    app: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<Ui>>,
    changes: &watch::Sender<u64>,
) -> Result<()> {
    {
        let mut ui = state.borrow_mut();
        if Plan::capture(&ui, None).is_none() {
            invalidate(&mut ui);
            return Ok(());
        }
    }
    let provider = app.provider(INTERFACE).await.map_err(bridge)?;
    let mut ui = state.borrow_mut();
    let plan = Plan::capture(&ui, provider);
    if ui.completion_refresh.closed {
        return Ok(());
    }
    if provider.is_some() && provider == ui.native_completion {
        if plan.is_some() {
            ui.pane().completion.projection = None;
            ui.completion_owner = provider;
        }
        replace_plan(&mut ui, None);
        return Ok(());
    }
    if ui.completion_refresh.plan == plan {
        return Ok(());
    }
    replace_plan(&mut ui, plan.clone());
    let Some(plan) = plan else {
        return Ok(());
    };
    // 扩展等待期间保持空投影，避免 Tab 接受本地回退候选。
    ui.pane().completion.projection = Some(CandidateProjection {
        text: plan.text.clone(),
        cursor: plan.cursor,
        commands: vec![],
    });
    ui.completion_owner = provider;
    ui.notify(crate::notifications::Level::Debug, "候选计算中");
    ui.sync_candidates();
    ui.completion_refresh.pending = true;
    let directory = ui.action_directory.clone();
    if directory
        .tasks
        .borrow()
        .get(TASK)
        .is_some_and(|t| !t.is_finished())
    {
        return Ok(());
    }
    let receiver = ui.completion_refresh.cancel.subscribe();
    drop(ui);
    let control = super::super::control::Control {
        application: app.clone(),
        root: root.clone(),
        code_owner: root.core_owner(),
        state: state.clone(),
        changes: changes.clone(),
    };
    let task = tokio::task::spawn_local(run(control, receiver));
    directory.tasks.borrow_mut().insert(TASK.into(), task);
    Ok(())
}

fn replace_plan(ui: &mut Ui, plan: Option<Plan>) {
    ui.completion_refresh.plan = plan;
    ui.completion_refresh.pending = false;
    ui.completion_refresh.key = None;
    ui.completion_refresh
        .cancel
        .send_modify(|v| *v = v.wrapping_add(1));
}

/// 安全键只做本地失效，退出路径保留独立于提供者的响应能力。
pub(crate) fn invalidate(ui: &mut Ui) {
    let provider = ui.completion_refresh.plan.as_ref().and_then(|p| p.provider);
    if ui.quitting || Plan::capture(ui, provider) != ui.completion_refresh.plan
    {
        replace_plan(ui, None);
    }
}

/// 仅原草稿的在途请求参与候选瞬态，已关闭或过期请求立即失效。
pub(crate) fn pending(ui: &Ui) -> bool {
    if !ui.completion_refresh.pending || ui.completion_refresh.closed {
        return false;
    }
    let provider = ui.completion_refresh.plan.as_ref().and_then(|p| p.provider);
    Plan::capture(ui, provider) == ui.completion_refresh.plan
}

/// 瞬态关闭在语义解析后立即撤销原请求及接受键，避免回调抢先提交。
pub(crate) fn dismiss(ui: &mut Ui) {
    if !pending(ui) {
        return;
    }
    let pane = ui.pane();
    pane.completion.dismiss(&pane.editor);
    replace_plan(ui, None);
    ui.sync_candidates();
}

/// 在 Vim 路由前捕获已解析的接受动作，保持输入线程即时返回。
pub(crate) fn defer_key(ui: &mut Ui, action: &str, key: KeyEvent) -> bool {
    if !pending(ui)
        || !matches!(
            action,
            "candidate.accept"
                | "candidate.submit"
                | "edit.submit"
                | "edit.complete"
        )
    {
        return false;
    }
    ui.completion_refresh.key = Some(key);
    ui.notify(
        crate::notifications::Level::Debug,
        "候选计算中，完成后接受当前草稿",
    );
    true
}

async fn run(
    control: super::super::control::Control,
    mut cancel: watch::Receiver<u64>,
) {
    loop {
        let ticket = *cancel.borrow_and_update();
        let plan = {
            let ui = control.state.borrow();
            if ui.completion_refresh.closed {
                return;
            }
            ui.completion_refresh.plan.clone()
        };
        let Some(plan) = plan else { return };
        let output =
            project(&control.application, &control.root, &plan, &mut cancel)
                .await;
        if *cancel.borrow() != ticket {
            continue;
        }
        let current = control.application.provider(INTERFACE).await;
        let output = match current {
            Ok(provider) if provider == plan.provider => output,
            _ => Err(Error::Protocol("候选提供者已更换或离线".into())),
        };
        if *cancel.borrow() != ticket {
            continue;
        }
        let key = {
            let mut ui = control.state.borrow_mut();
            if Plan::capture(&ui, plan.provider).as_ref() != Some(&plan)
                || *cancel.borrow() != ticket
            {
                ui.completion_refresh.pending = false;
                ui.completion_refresh.key = None;
                return;
            }
            let accepts = output.as_ref().is_ok_and(|c| !c.is_empty());
            commit(&mut ui, &plan, output);
            ui.completion_refresh.pending = false;
            ui.completion_refresh.key.take().filter(|_| accepts)
        };
        if let Some(key) = key {
            match control.key(key).await {
                Ok(reply) => {
                    control.state.borrow_mut().pending_actions.push_back(reply)
                }
                Err(error) => control
                    .state
                    .borrow_mut()
                    .notify_action_failure("candidate.accept", &error),
            }
        }
        control.state.borrow_mut().sync_candidates();
        super::super::desktop::touch(&control.changes);
        if *cancel.borrow() != ticket {
            continue;
        }
        return;
    }
}

fn commit(ui: &mut Ui, plan: &Plan, output: Result<Vec<SlashCommand>>) {
    match output {
        Ok(commands) => {
            ui.completion_owner = plan.provider;
            if commands.is_empty() {
                ui.notify(
                    crate::notifications::Level::Debug,
                    "候选为空，输入保持不变",
                );
            } else if ui.message.starts_with("候选计算中") {
                ui.message.clear();
            }
            ui.pane().completion.projection = Some(CandidateProjection {
                text: plan.text.clone(),
                cursor: plan.cursor,
                commands,
            });
        }
        Err(error) => {
            ui.notify(crate::notifications::Level::Error, error.to_string());
            ui.pane().completion.projection = Some(CandidateProjection {
                text: plan.text.clone(),
                cursor: plan.cursor,
                commands: vec![],
            });
        }
    }
}

async fn project(
    app: &Application,
    root: &GuestContext,
    plan: &Plan,
    cancel: &mut watch::Receiver<u64>,
) -> Result<Vec<SlashCommand>> {
    let scope = app
        .scope_in(root, "ui.completion.request", vec![QUERY_INTERFACE.into()])
        .await
        .map_err(bridge)?;
    // 取消只丢弃调用 Future；Scope 始终显式关闭并等待调用租约释放。
    let query = query(app, &scope, plan);
    let output = tokio::select! {
        biased;
        _ = cancel.changed() => Err(Error::Protocol("候选请求已更新".into())),
        output = tokio::time::timeout(Duration::from_millis(250), query) => {
            output.unwrap_or_else(|_| Err(Error::Protocol(
                "候选计算超过250ms，输入保持不变".into(),
            )))
        }
    };
    let cleanup = scope.close().await.map_err(bridge);
    output.and_then(|value| cleanup.map(|_| value))
}

async fn query(
    app: &Application,
    scope: &composition_host::Scope,
    plan: &Plan,
) -> Result<Vec<SlashCommand>> {
    let object = scope.require(QUERY_INTERFACE).await.map_err(bridge)?;
    let client = CompletionQueryServiceClient::new(object, scope.context())
        .map_err(bridge)?;
    if app.provider(INTERFACE).await.map_err(bridge)? != plan.provider {
        return Err(Error::Protocol("候选提供者已更换".into()));
    }
    let choices = client.filter(plan.request()).await.map_err(bridge)??;
    validate(plan, choices)
}

fn validate(plan: &Plan, choices: Vec<Choice>) -> Result<Vec<SlashCommand>> {
    let mut seen = BTreeSet::new();
    choices
        .into_iter()
        .map(|choice| {
            if !seen.insert(choice.name.clone()) {
                return Err(Error::InvalidOutput("候选包含重复命令".into()));
            }
            plan.commands
                .iter()
                .find(|command| {
                    command.name == choice.name
                        && command.generation == choice.generation
                })
                .cloned()
                .ok_or_else(|| {
                    Error::InvalidOutput("候选引用未知或过期命令".into())
                })
        })
        .collect()
}

/// 停止输入后先取消和排空候选，再关闭提供者所属的根 Scope。
pub(crate) async fn drain(state: &Rc<RefCell<Ui>>) -> Result<()> {
    let directory = {
        let mut ui = state.borrow_mut();
        ui.completion_refresh.closed = true;
        replace_plan(&mut ui, None);
        ui.action_directory.clone()
    };
    let task = directory.tasks.borrow_mut().remove(TASK);
    if let Some(task) = task {
        task.await
            .map_err(|e| Error::Protocol(format!("候选查询退出失败：{e}")))?;
    }
    Ok(())
}
