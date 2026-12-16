//! 全屏多agent客户端：Coordinator拥有业务状态，Desktop拥有界面状态
//!
//! 输入匹配使用本地规则；异步内容准备在绘制之外执行，render只读已准备数据。
//! 流式事件仅更新UI副本，sequence有缺口时回权威快照，不能让增量缓存成为业务权威
mod actions;
mod approval_commands;
mod bindings;
mod bootstrap;
pub use bootstrap::{run_bootstrap_in_application, run_with_bootstrap};
mod command_panel;
pub mod command_syntax;
mod commands;
mod context_status;
pub use context_status::{ContextOrigin, ContextPart, ContextStatus};
pub mod clipboard;
/// TUI 自有主题和键位声明，不初始化界面。
pub mod configuration;
mod editor;
pub mod embedded_terminal;
pub mod external_editor;
mod feedback;
mod images;
mod interaction_messages;
pub mod keymap;
mod keymap_browser;
mod keys;
pub mod localization;
mod messages;
/// 统一提醒与平台投递状态。
pub mod notifications;
/// 安全启动时的项目来源审批界面。
pub mod project_trust;
mod vim;
mod which_key;
pub use keys::key_action;
pub mod framework;
#[cfg(test)]
mod help_lifecycle_tests;
pub mod scene;
pub use bindings::Bindings;
pub mod group_mentions;
mod groups;
#[allow(dead_code)] // TODO(paged-consumers)：分页消费逐步接线后移除此豁免。
pub(crate) mod history_pages;
mod input_dispatch;
mod input_queue;
mod render;
mod role_inspection;
mod scroll_motion;
mod state;
mod task_graph;
mod thinking;
mod tool_inspection;
mod workspace;
pub use commands::SlashCommand;
use composition_host::Application;
#[cfg(test)]
use crossterm::event::{KeyCode, KeyModifiers};
use crossterm::{
    event::{
        DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, Event,
        EventStream, KeyEventKind,
    },
    execute,
    terminal::{LeaveAlternateScreen, disable_raw_mode},
};
pub use editor::Editor;
use futures_util::StreamExt;
use magumu_session_api::{Client, Command, Error, Result, Snapshot};
#[cfg(test)]
use ratatui::Terminal;
pub use render::{prepare, render};
pub mod components;
pub use components::{NotificationRequest, Notify, NotifyClient, NotifyLevel};
pub use state::{Ui, View};
use std::io::{IsTerminal, stdout};
pub use workspace::{AppBuffer, BufferKind};

struct Guard;
impl Drop for Guard {
    fn drop(&mut self) {
        restore();
    }
}
fn restore() {
    images::terminal::cleanup(&mut stdout());
    let _ = disable_raw_mode();
    let _ = execute!(
        stdout(),
        DisableBracketedPaste,
        DisableFocusChange,
        DisableMouseCapture,
        LeaveAlternateScreen,
        crossterm::cursor::Show
    );
}
// 区分装配、应用扩展与终端就绪耗时，诊断中只保存阶段名和时长。
fn startup_stage(stage: &'static str, started: std::time::Instant) {
    tracing::debug!(
        event = "tui_startup_stage",
        stage,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "界面启动阶段完成"
    );
}

/// 启动默认键位TUI；恢复终端并回收UI资源，退出请求交Application所有者收尾
pub async fn run(client: Client) -> Result<()> {
    run_with_bindings(client, Bindings::default()).await
}
/// 使用显式键位启动TUI，不读取另一份用户配置；终端和组件错误通过Result返回
pub async fn run_with_bindings(
    client: Client,
    bindings: Bindings,
) -> Result<()> {
    run_with_setup(client, bindings, |_| std::future::ready(Ok(()))).await
}
/// 在初始UI装配后、进入事件循环前运行一次可信宿主setup
///
/// 必须在LocalSet及真实终端调用；回收UI任务和终端，显式退出时请求Application关闭。
/// 订阅缺口重新读取权威快照，后台准备只提交通过版本复核的结果
pub async fn run_with_setup<F, Fut>(
    client: Client,
    bindings: Bindings,
    setup: F,
) -> Result<()>
where
    F: FnOnce(components::DesktopSession) -> Fut,
    Fut: std::future::Future<Output = Result<()>>,
{
    initialize_terminal()?;
    let started = std::time::Instant::now();
    let ui = components::DesktopSession::mount(&client, bindings).await?;
    startup_stage("desktop", started);
    let result = run_desktop(
        client.application(),
        ui.clone(),
        setup,
        started,
        None,
        None,
    )
    .await;
    // 任何初始化/输入/绘制错误都经过同一所有权根回收；
    // run_desktop 返回前先释放初始化 future 和事件任务，再撤销其依赖。
    let cleanup = ui.close().await;
    result.and(cleanup)
}

/// 在UI本地Application内消费初始快照，装配后执行可信宿主setup。
///
/// 须在UI线程的LocalSet及真实终端调用；退出时回收UI资源并恢复终端。
/// 显式退出向共享Application请求关闭，业务服务通过core访问。
pub async fn run_in_application<F, Fut>(
    application: Application,
    snapshot: Snapshot,
    bindings: Bindings,
    setup: F,
) -> Result<()>
where
    F: FnOnce(components::DesktopSession) -> Fut,
    Fut: std::future::Future<Output = Result<()>>,
{
    initialize_terminal()?;
    let started = std::time::Instant::now();
    let ui = components::DesktopSession::mount_in_application(
        application.clone(),
        bindings,
        snapshot,
    )
    .await?;
    startup_stage("desktop", started);
    let result =
        run_desktop(application, ui.clone(), setup, started, None, None).await;
    let cleanup = ui.close().await;
    result.and(cleanup)
}

fn initialize_terminal() -> Result<()> {
    tracing::info!(event = "tui_started", "启动全屏终端");
    if !std::io::stdin().is_terminal() || !stdout().is_terminal() {
        return Err(Error::Configuration(
            "TUI requires a terminal; use --headless for redirected IO".into(),
        ));
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore();
        previous(info);
    }));
    Ok(())
}

async fn run_desktop<F, Fut>(
    application: Application,
    ui: components::DesktopSession,
    setup: F,
    started: std::time::Instant,
    terminal: Option<components::TerminalClient>,
    input: Option<input_dispatch::InputHandoff>,
) -> Result<()>
where
    F: FnOnce(components::DesktopSession) -> Fut,
    Fut: std::future::Future<Output = Result<()>>,
{
    // 提供者、命令、图片预算与语言在创建 Terminal 之前全部冻结。
    setup(ui.clone()).await?;
    startup_stage("setup", started);
    let bridge = components::AgentBridge::mount_local(&ui).await?;
    startup_stage("bridge", started);
    let mut events = bridge.subscribe();
    // 订阅后读取与常规刷新相同的展示视图，覆盖初始化期间已确认的更新。
    let snapshot = bridge.refresh().await?;
    ui.apply_prepared_snapshot(snapshot).await?;
    startup_stage("snapshot", started);
    let terminal = match terminal {
        Some(terminal) => terminal,
        None => components::TerminalClient::mount(&ui).await?,
    };
    startup_stage("terminal", started);
    let mut graphics = terminal.subscribe();
    let mut changes = ui.subscribe();
    let mut viewport_changes = ui.subscribe_viewport();
    let input_dispatch::InputHandoff {
        events: mut input,
        calls: mut dispatching,
        replies: queued,
    } = input.unwrap_or_default();
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(34));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut heartbeat =
        tokio::time::interval(std::time::Duration::from_secs(1));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // 仅有等待中的输入或排版才启用短周期重试，静止画面沿用维护心跳。
    let mut retry_tick =
        tokio::time::interval(std::time::Duration::from_millis(250));
    retry_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut dirty = true;
    let mut needs_prepare = true;
    let mut needs_viewport = false;
    let mut has_prepared = false;
    // 内容扩展在独立可回收任务中计算，收键和已准备画面的绘制不等待它
    let mut preparing = tokio::task::JoinSet::new();
    // 只串行展示副本的提交与准备；远端快照读取期间可继续准备旧副本。
    let display = std::rc::Rc::new(tokio::sync::Mutex::new(()));
    let mut refresh = false;
    let mut refresh_ticket = 0u64;
    let mut unknown_ticket = 0u64;
    let mut observed_sequence = ui.sequence();
    let mut syncing = tokio::task::JoinSet::new();
    let mut updating =
        tokio::task::JoinSet::<(Result<components::InputReply>, bool)>::new();
    let mut deltas = Vec::new();
    let (completed, mut replies) = tokio::sync::mpsc::channel(16);
    let mut pending = tokio::task::JoinSet::new();
    let mut maintenance = tokio::task::JoinSet::new();
    let (resolved, mut resolutions) = tokio::sync::mpsc::channel(16);
    let mut resolving = tokio::task::JoinSet::new();
    let reply_bridge = bridge.clone();
    let reply_ui = ui.clone();
    // One worker preserves the original reply / withdrawal restoration order.
    resolving.spawn_local(async move {
        while let Some(reply) = replies.recv().await {
            let targets = reply_ui
                .state()
                .borrow()
                .agent_buffers
                .iter()
                .map(|(agent, buffers)| (*agent, buffers.editor))
                .collect::<std::collections::BTreeMap<_, _>>();
            let (reply, draft) = resolve_command_reply(reply, |id| {
                reply_bridge.withdrawn_draft(id)
            })
            .await;
            if resolved.send((reply, draft, targets)).await.is_err() {
                break;
            }
        }
    });
    for response in queued {
        if let Some(command) = response.command {
            queue_command(
                &mut pending,
                &bridge,
                &completed,
                &ui,
                command,
                response.auto_assign,
            );
        }
    }
    let mut quitting = false;
    let mut quit_requested = false;
    let mut first_frame = true;
    let mut first_input = true;
    while !quitting {
        tokio::select! {
                    Some(result) = updating.join_next(), if !updating.is_empty() => {
                        let (result, changed) = result.map_err(|error| {
                            Error::Protocol(format!("进度更新任务失败：{error}"))
                        })?;
                        if result.is_err() {
                            refresh = true;
                            refresh_ticket = refresh_ticket.wrapping_add(1);
                        }
                        dirty |= changed;
                        needs_prepare |= changed;
                    }
                    completion = dispatching.next(), if !dispatching.is_empty() => {
                        dispatching.progressed(&ui);
                        quit_requested = false;
                        if let Ok(response) = completion.result {
                            quitting = response.quitting;
                            if let Some(command) = response.command {
                                ui.input_notice(
                                    notifications::Level::Debug,
                                    "Request pending…".into(),
                                );
                                queue_command(
                                    &mut pending,
                                    &bridge,
                                    &completed,
                                    &ui,
                                    command,
                                    response.auto_assign,
                                );
                            }
                        }
                        dirty = true;
                        if completion.viewport {
                            needs_viewport = true;
                        } else {
                            needs_prepare = true;
                        }
                    }
                    Some(result) = maintenance.join_next(), if !maintenance.is_empty() => {
                        result.map_err(|error| {
                            Error::Protocol(format!("终端回收任务失败：{error}"))
                        })??;
                        dirty = true;
                        needs_prepare = true;
                    }
                    Some(result) = resolving.join_next(), if !resolving.is_empty() => {
                        result.map_err(|error| {
                            Error::Protocol(format!("撤回快照任务失败：{error}"))
                        })?;
                    }
                    _ = graphics.changed() => {
                        dirty = true;
                    }
                    _ = changes.changed() => {
                        dirty = true;
                        needs_prepare = true;
                    }
                    _ = viewport_changes.changed() => {
                        dirty = true;
                        needs_viewport = true;
                    }
                    Some(result) = preparing.join_next(), if !preparing.is_empty() => {
                        result.map_err(|error| {
                            Error::Protocol(format!("内容准备任务失败：{error}"))
                        })??;
                        dirty = true;
                        has_prepared = true;
                    }
                    Some(result) = syncing.join_next(), if !syncing.is_empty() => {
                        let (ticket, unknown, result) = result.map_err(|error| {
                            Error::Protocol(format!("快照同步任务失败：{error}"))
                        })?;
                        result?;
                        // 同步期间若又收到变化，继续获取下一份快照，不能静默丢掉这些事件
                        refresh = display_needs_refresh(
                            (ticket, unknown), (refresh_ticket, unknown_ticket),
                            ui.sequence(), observed_sequence,
                        );
                        dirty = true;
                        needs_prepare = true;
                    },
                    event = input.next(), if !quit_requested => match event {
                        Some(Ok(Event::Key(key)))
                            if key.kind == KeyEventKind::Press => {
                            quit_requested = ui.is_quit_key(key);
                            enqueue_input(&mut dispatching, &ui,
                                components::InputAction::Key(key));
                            if first_input {
                                startup_stage("first_input", started);
                                first_input = false;
                            }
                            dirty = true;
                            needs_prepare = true;
                        },
                        Some(Ok(Event::Paste(text))) => {
                            enqueue_input(&mut dispatching, &ui,
                                components::InputAction::Paste(text));
                            dirty = true;
                            needs_prepare = true;
                        }
                        Some(Ok(Event::Mouse(event))) => {
                            dirty |= enqueue_input(&mut dispatching, &ui,
                                components::InputAction::Mouse(event));
                        }
                        Some(Ok(Event::Resize(..))) => {
                            dirty = true;
                            needs_prepare = true;
                        }
                        Some(Ok(Event::FocusGained)) => {
                            ui.state().borrow_mut().terminal_focus_changed(true);
                        }
                        Some(Ok(Event::FocusLost)) => {
                            ui.state().borrow_mut().terminal_focus_changed(false);
                        }
                        Some(Err(error)) => return Err(Error::Io(error.to_string())),
                        None => break,
                        _ => {},
                    },
                    event = events.recv() => {
                        match event {
                            Ok(event) if event.sequence > ui.sequence() => {
                                observed_sequence =
                                    observed_sequence.max(event.sequence);
                                let previous = deltas.last()
                                    .map_or(ui.sequence(),
                                        |event: &magumu_session_api::Event| {
                                            event.sequence
                                        });
                                if !refresh
                                    && matches!(event.kind,
                                        magumu_session_api::EventKind::TextDelta { .. }
                                        | magumu_session_api::EventKind::ToolProgress { .. })
                                    && event.sequence == previous.saturating_add(1)
                                    && deltas.len() < 4096
                                {
                                    if !components::buffer_stream_event(
                                        &mut deltas, event,
                                    ) {
                                        refresh = true;
                                        refresh_ticket = refresh_ticket.wrapping_add(1);
                                        deltas.clear();
                                    }
                                } else {
                                    refresh = true;
                                    refresh_ticket = refresh_ticket.wrapping_add(1);
                                    deltas.clear();
                                }
                            },
                            Err(_) => {
                                unknown_ticket = unknown_ticket.wrapping_add(1);
                                refresh = true;
                                refresh_ticket = refresh_ticket.wrapping_add(1);
                                deltas.clear();
                            },
                            _ => {},
                        }
                    },
                    Some((result, draft, targets)) = resolutions.recv() => {
        let (level, notice) = match result {
                            Ok((id, withdrawn)) => {
                                if withdrawn {
                                    let draft = draft.ok_or_else(|| {
                                        Error::Protocol("撤回草稿缺失".into())
                                    })??;
                                    input_queue::restore_checked(
                                        &mut ui.state().borrow_mut(),
                                        draft, &targets,
                                    )?;
                                }
        confirmation_notice(id)
                            },
                            Err(error) => {
        ui.notify_action_failure("agent.command", &error);
        (notifications::Level::Debug, error.to_string())
                            }
                        };
        ui.input_notice(level, notice);
                        refresh = true;
                        refresh_ticket = refresh_ticket.wrapping_add(1);
                        unknown_ticket = unknown_ticket.wrapping_add(1);
                        dirty = true;
                    }
                    _ = retry_tick.tick(), if !dispatching.is_empty()
                        || ui.state().borrow().layout_retry_pending => {
                        if ui.take_layout_retry() {
                            dirty = true;
                            needs_prepare = true;
                        }
                        if let Some(notice) = dispatching.waiting_notice() {
                            ui.input_notice(notifications::Level::Debug, notice);
                            dirty = true;
                        }
                    },
                    _ = heartbeat.tick() => {
                        if maintenance.is_empty() {
                            let state = ui.state();
                            maintenance.spawn_local(async move {
                                embedded_terminal::poll_exit(&state).await
                            });
                        }
                        if ui.poll_notifications() {
                            dirty = true;
                            needs_prepare = true;
                        }
                    },
                    _ = tick.tick(), if dirty || needs_prepare || needs_viewport
                        || refresh
                        || !deltas.is_empty() || ui.input_timer_active()
                        || ui.scroll_active() || ui.feedback_active() => {
                        dirty |= ui.advance_feedback(std::time::Instant::now());
                        if ui.advance_scroll(std::time::Instant::now()) {
                            dirty = true;
                            needs_viewport = true;
                        }
                        if needs_viewport && preparing.is_empty()
                            && updating.is_empty()
                            && dispatching.is_empty()
                            && !needs_prepare {
                            let ui = ui.clone();
                            let display = display.clone();
                            preparing.spawn_local(async move {
                                let _ready = display.lock().await;
                                ui.prepare_scroll().await
                            });
                            needs_viewport = false;
                        }
                        while let Some(response) = ui.take_action_reply() {
                            if let Some(command) = response.command {
                queue_command(
                    &mut pending,
                    &bridge,
                    &completed,
                    &ui,
                                    command,
                                    response.auto_assign,
                                );
                            }
                            if response.quitting {
                                quitting = true;
                            }
                        }
                        if dispatching.is_empty() && ui.expire_input() {
                            dirty = true;
                            needs_prepare = true;
                        }
                        if refresh {
                            if syncing.is_empty() {
                                let (bridge, ui, ticket, unknown) = (
                                    bridge.clone(), ui.clone(),
                                    refresh_ticket, unknown_ticket,
                                );
                                let display = display.clone();
                                syncing.spawn_local(async move {
                                    let result = async {
                                        let snapshot = bridge.refresh().await?;
                                        ui.apply_snapshot_when_ready(
                                            snapshot, display.lock(),
                                        ).await?;
                                        Ok::<_, Error>(())
                                    }.await;
                                    (ticket, unknown, result)
                                });
                            }
                        } else if !needs_prepare && !deltas.is_empty()
                            && preparing.is_empty() && updating.is_empty() {
                            // 上批增量或输入要求准备时，先提供稳定的准备窗口。
                            // 持续流量不能每帧先更新代次、一直推迟正文与chrome。
                            // 展示副本在本次准备期间冻结，业务Actor继续完整消费。
                            // 增量邮箱保持原事件/字节上限；准备完成后一次应用最新批次，
                            // 避免25Hz正文不断使同一计算过期，导致纯流窗口永久饥饿。
                            let update = components::InputAction::TextDeltas(
                                std::mem::take(&mut deltas),
                            );
                            let ui = ui.clone();
                            updating.spawn_local(async move {
                                let generation = ui.content_generation();
                                let result = ui.dispatch(update).await;
                                (result, generation != ui.content_generation())
                            });
                        }
                        if dirty {
                            if needs_prepare && preparing.is_empty()
                                && dispatching.is_empty()
                                && updating.is_empty()
                            {
                                let (width, height) = terminal.size().await?;
                                let ui = ui.clone();
                                let display = display.clone();
                                preparing.spawn_local(async move {
                                    let _ready = display.lock().await;
                                    let action = components::InputAction::Prepare {
                                        width, height,
                                    };
                                    ui.dispatch(action)
                                        .await.map(|_| ())
                                });
                                needs_prepare = false;
                                needs_viewport = false;
                            }
                            terminal.draw().await?;
                            if first_frame {
                                startup_stage("first_frame", started);
                                first_frame = false;
                            }
                            dirty = false;
                            if has_prepared && cfg!(debug_assertions)
                                && std::env::var_os("MAGUMU_TEST_PANIC").is_some()
                            {
                                panic!("terminal restoration test");
                            }
                        }
                    },
                }
        if let Some(request) = ui.take_editor_request() {
            // 子进程独占终端输入，退出后恢复Crossterm轮询。
            drop(input);
            let edited = terminal.edit(request.argv, request.text).await;
            input = EventStream::new();
            let result = match edited {
                Ok(Ok(text)) => ui.apply_external_editor(request.target, text),
                Ok(Err(failure)) => {
                    ui.report_editor_failure(failure);
                    Ok(None)
                }
                Err(error) => Err(error),
            };
            match result {
                Ok(Some(command)) => queue_command(
                    &mut pending,
                    &bridge,
                    &completed,
                    &ui,
                    command,
                    None,
                ),
                Ok(None) => {}
                Err(error) => {
                    ui.input_notice(
                        notifications::Level::Error,
                        error.to_string(),
                    );
                }
            }
            dirty = true;
            needs_prepare = true;
        }
    }
    // 关闭组件作用域之前，先释放输入调用的观察者。
    dispatching.clear();
    updating.abort_all();
    while updating.join_next().await.is_some() {}
    preparing.abort_all();
    while preparing.join_next().await.is_some() {}
    syncing.abort_all();
    while syncing.join_next().await.is_some() {}
    resolving.abort_all();
    while resolving.join_next().await.is_some() {}
    while let Some(result) = maintenance.join_next().await {
        result.map_err(|error| {
            Error::Protocol(format!("终端回收任务失败：{error}"))
        })??;
    }
    ui.input_notice(
        notifications::Level::Info,
        "Stopping agents and collecting in-flight operations…".into(),
    );
    terminal.draw().await?;
    terminal.close().await?;
    if quitting {
        application.request_shutdown();
    }
    drop(resolutions);
    while pending.join_next().await.is_some() {}
    bridge.close().await?;
    tracing::info!(event = "tui_stopped", "终端执行收尾完成");
    Ok(())
}
fn enqueue_input(
    dispatching: &mut input_dispatch::InputDispatch,
    ui: &components::DesktopSession,
    action: components::InputAction,
) -> bool {
    let before = dispatching.len();
    if let Err(error) = dispatching.enqueue(ui, action) {
        dispatching.rejected(ui, &error);
        return true;
    }
    before != dispatching.len()
}

fn display_needs_refresh(
    captured: (u64, u64),
    current: (u64, u64),
    sequence: u64,
    observed: u64,
) -> bool {
    // 新的已知事件可以已被权威快照覆盖；只有真实序号欠账才继续同步。
    // 丢事件和命令确认没有可靠序号，因此始终保留独立的不确定票据。
    current.1 != captured.1 || (current.0 != captured.0 && sequence < observed)
}

fn confirmation_notice(
    id: magumu_session_api::Id,
) -> (notifications::Level, String) {
    (notifications::Level::Debug, format!("Confirmed #{id}"))
}

async fn resolve_command_reply<F, Fut>(
    reply: Result<(magumu_session_api::Id, bool)>,
    read_draft: F,
) -> (
    Result<(magumu_session_api::Id, bool)>,
    Option<Result<input_queue::WithdrawnDraft>>,
)
where
    F: FnOnce(magumu_session_api::Id) -> Fut,
    Fut: std::future::Future<Output = Result<input_queue::WithdrawnDraft>>,
{
    let restored = match &reply {
        Ok((id, true)) => Some(read_draft(*id).await),
        _ => None,
    };
    (reply, restored)
}

/// 两个输入入口共用同一提交路径；后台任务由主循环在退出时统一回收
fn queue_command(
    pending: &mut tokio::task::JoinSet<()>,
    bridge: &components::AgentBridge,
    completed: &tokio::sync::mpsc::Sender<
        Result<(magumu_session_api::Id, bool)>,
    >,
    ui: &components::DesktopSession,
    command: Command,
    agent: Option<magumu_session_api::Id>,
) {
    let bridge = bridge.clone();
    let completed = completed.clone();
    let submission = ui.take_btw_submission(&command);
    let btw_command =
        matches!(command, Command::StartBtw { .. } | Command::CloseBtw { .. });
    let gate = ui.btw_command_gate();
    let ui = ui.clone();
    while pending.try_join_next().is_some() {}
    pending.spawn_local(async move {
        // 同所有者的重开等待旧支线清理；只有提交任务等待，UI继续收键。
        let _btw = if btw_command {
            Some(gate.lock().await)
        } else {
            None
        };
        let withdrawn = matches!(command, Command::WithdrawInput { .. });
        let result = submit(&bridge, command, agent)
            .await
            .map(|id| (id, withdrawn));
        if let (Some(submission), Ok((run, _))) = (submission, &result)
            && let Some(run) = ui.confirm_btw_submission(submission, *run)
        {
            let closed = bridge.command(Command::CloseBtw { run }).await;
            if let Err(error) = closed {
                let _ = completed.send(Err(error)).await;
            }
        }
        let _ = completed.send(result).await;
    });
}

async fn submit(
    client: &components::AgentBridge,
    command: Command,
    agent: Option<magumu_session_api::Id>,
) -> Result<magumu_session_api::Id> {
    let id = client.command(command).await?;
    if let Some(agent) = agent {
        client
            .command(Command::Assign {
                task: id,
                agent,
                revision: 0,
            })
            .await?;
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn suspended_withdrawal_keeps_input_drawing_and_cancel_ready() {
        tokio::task::LocalSet::new().run_until(async {
            let (release, blocked) = tokio::sync::oneshot::channel();
            let (started, observing) = tokio::sync::oneshot::channel();
            let mut resolving = tokio::task::JoinSet::new();
            resolving.spawn_local(resolve_command_reply(Ok((42, true)), |id| async move {
                assert_eq!(id, 42);
                started.send(()).unwrap();
                blocked.await.unwrap();
                Err(Error::Cancelled)
            }));
            observing.await.unwrap();
            let mut initial = magumu_session_api::Snapshot::default();
            initial.agents.insert(1, magumu_session_api::Agent {
                backend: None,
                id: 1,
                name: "held-service".into(),
                role: "reviewer".into(),
                model: "demo".into(),
                workspace: ".".into(),
                session: 1,
                current: None,
                queue: vec![],
                revision: 0,
                enabled: true,
            });
            let mut ui = Ui::new(initial);
            ui.focus_editor().unwrap();
            let mut terminal = Terminal::new(
                ratatui::backend::TestBackend::new(80, 24),
            ).unwrap();
            // A ready input/frame branch must win while the service is held.
            tokio::select! {
                biased;
                _ = resolving.join_next() => panic!("snapshot completed early"),
                _ = std::future::ready(()) => {
                    press(&mut ui, KeyCode::Char('x'));
                    prepare(&mut ui, terminal.get_frame().area());
                    terminal.draw(|frame| render(frame, &ui)).unwrap();
                    let text = terminal.backend().buffer().content.iter()
                        .map(|cell| cell.symbol()).collect::<String>();
                    assert!(text.contains('x'));
                    ui.pane().editor.take();
                    assert!(matches!(key_action(&mut ui,
                        crossterm::event::KeyEvent::new(
                            KeyCode::Char('c'), KeyModifiers::CONTROL,
                        )).unwrap(), Some(Command::CancelCurrent { .. })));
                }
            }
            release.send(()).unwrap();
            let (reply, draft) = resolving.join_next().await.unwrap().unwrap();
            assert_eq!(reply.unwrap(), (42, true));
            assert!(matches!(draft, Some(Err(Error::Cancelled))));
        }).await;
    }
    #[test]
    fn authoritative_snapshot_covers_known_events_but_keeps_unknown_gaps() {
        assert!(!display_needs_refresh((1, 0), (50, 0), 150, 150));
        assert!(display_needs_refresh((1, 0), (50, 0), 149, 150));
        assert!(display_needs_refresh((1, 0), (1, 1), 150, 150));
        assert!(!display_needs_refresh((50, 1), (50, 1), 150, 150));
    }
    #[test]
    fn switching_tabs_keeps_bounded_layouts_and_last_successful_frames() {
        let mut ui = Ui::new(magumu_session_api::Snapshot::default());
        let area = ratatui::layout::Rect::new(0, 0, 120, 40);
        prepare(&mut ui, area);
        let keys = ui.wrap_cache.borrow().keys().copied().collect::<Vec<_>>();
        let windows = ui.document_frames.keys().copied().collect::<Vec<_>>();
        assert!(!keys.is_empty());
        ui.select_view(crate::View::Tasks).unwrap();
        prepare(&mut ui, area);
        for key in &keys {
            assert!(ui.wrap_cache.borrow().contains_key(key));
        }
        for window in &windows {
            assert!(ui.document_frames.contains_key(window));
        }
        ui.select_view(crate::View::Agents).unwrap();
        prepare(&mut ui, area);
        assert!(ui.wrap_cache.borrow().len() <= keys.len() + 4);
        // 同宽旧布局仍在；换宽使用独立几何分区，主题只重绘单元格。
        prepare(&mut ui, ratatui::layout::Rect::new(0, 0, 100, 40));
        assert!(ui.wrap_cache.borrow().keys().any(|key| key.1 < 100));
    }
    #[test]
    fn long_wrapped_history_keeps_final_reply_and_terminal_status_in_view() {
        for (width, height) in [(80, 24), (110, 30), (60, 18)] {
            let mut snapshot = magumu_session_api::Snapshot::default();
            snapshot.agents.insert(
                1,
                magumu_session_api::Agent {
                    backend: None,
                    id: 1,
                    name: "test".into(),
                    role: "reviewer".into(),
                    model: "main".into(),
                    workspace: ".".into(),
                    session: 1,
                    current: None,
                    queue: vec![],
                    revision: 0,
                    enabled: true,
                },
            );
            let tool_result = serde_json::json!({
                "ok": true,
                "result": {"content": "很长的工具原文\n".repeat(2000)}
            });
            let answer = format!(
                "{}\nFINAL_RESULT_VISIBLE",
                "longword 中文段落 wrapped words ".repeat(500)
            );
            snapshot.sessions.insert(
                1,
                magumu_session_api::Session {
                    recovery: magumu_session_api::RecoveryState::default(),
                    id: 1,
                    messages: vec![
                        magumu_session_api::Message::text(
                            "tool",
                            tool_result.to_string(),
                        ),
                        magumu_session_api::Message::text("assistant", answer),
                    ],
                    summaries: vec![],
                    context_tokens: 0,
                    context_revision: 0,
                },
            );
            snapshot.runs.insert(
                2,
                magumu_session_api::Run {
                    id: 2,
                    agent: 1,
                    task: 3,
                    subject:
                        magumu_session_api::ExecutionSubject::ConversationTurn(
                            3,
                        ),
                    lease: 1,
                    state: magumu_session_api::RunState::Completed,
                    prompt: String::new(),
                    tools: vec![],
                    text: String::new(),
                    error: None,
                    steps: 1,
                    input_tokens: 0,
                    output_tokens: 0,
                    requests: vec![],
                },
            );
            let mut ui = Ui::new(snapshot);
            let mut terminal = Terminal::new(
                ratatui::backend::TestBackend::new(width, height),
            )
            .unwrap();
            {
                let area = terminal.get_frame().area();
                prepare(&mut ui, area);
                terminal.draw(|f| render(f, &ui))
            }
            .unwrap();
            let text = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|c| c.symbol())
                .collect::<String>();
            assert!(
                text.contains("FINAL_RESULT_VISIBLE"),
                "final result hidden at {width}x{height}"
            );
            let visible = text
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>();
            assert!(visible.contains("本轮会话已完成"));
            assert!(ui.desktop.windows().any(|w| w.viewport.scroll > 0));
        }
    }
    #[test]
    fn model_failure_is_visible_without_a_tool_call_and_keeps_partial_text() {
        let mut snapshot = magumu_session_api::Snapshot::default();
        snapshot.agents.insert(
            1,
            magumu_session_api::Agent {
                backend: None,
                id: 1,
                name: "test".into(),
                role: "reviewer".into(),
                model: "main".into(),
                workspace: ".".into(),
                session: 1,
                current: None,
                queue: vec![],
                revision: 0,
                enabled: true,
            },
        );
        let mut ui = Ui::new(snapshot.clone());
        snapshot.runs.insert(
            2,
            magumu_session_api::Run {
                id: 2,
                agent: 1,
                task: 3,
                subject: magumu_session_api::ExecutionSubject::Task(3),
                lease: 1,
                state: magumu_session_api::RunState::Failed,
                prompt: String::new(),
                tools: vec![],
                text: "partial reply".into(),
                error: Some(magumu_session_api::Error::ModelHttp {
                    code: None,
                    retry_after_ms: None,
                    status: 400,
                    message: "Unsupported model name".into(),
                }),
                steps: 1,
                input_tokens: 0,
                output_tokens: 0,
                requests: vec![],
            },
        );
        ui.update(snapshot);
        assert!(ui.message.contains("HTTP 400"));
        let mut terminal =
            Terminal::new(ratatui::backend::TestBackend::new(100, 28)).unwrap();
        {
            let area = terminal.get_frame().area();
            prepare(&mut ui, area);
            terminal.draw(|f| render(f, &ui))
        }
        .unwrap();
        let text = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect::<String>();
        assert!(text.contains("HTTP 400"));
        assert!(text.contains("Unsupported model name"));
        assert!(text.contains("FAILED"));
        assert!(text.contains("partial reply"));
    }
    fn press(ui: &mut Ui, code: KeyCode) -> Option<Command> {
        key_action(
            ui,
            crossterm::event::KeyEvent::new(code, KeyModifiers::NONE),
        )
        .unwrap()
    }
    #[test]
    fn quit_command_completes_then_exits_through_action() {
        let mut ui = Ui::new(magumu_session_api::Snapshot::default());
        assert!(ui.commands.iter().any(|entry| entry.name == "/quit"));
        assert!(crate::commands::builtin_syntax("/quit").is_some());
        assert!(ui.command("/quit unexpected".into()).is_err());
        assert!(!ui.quitting);

        ui.pane().editor.insert("/quit");
        assert!(press(&mut ui, KeyCode::Tab).is_none());
        assert_eq!(ui.pane().editor.text, "/quit ");
        assert!(!ui.quitting);
        assert!(press(&mut ui, KeyCode::Enter).is_none());
        assert!(ui.quitting);
        assert!(ui.snapshot.runs.is_empty());
        assert!(ui.snapshot.tasks.is_empty());
    }

    #[test]
    fn removed_layout_slashes_have_no_catalogue_or_execution_path() {
        let removed = [
            "/vsplit",
            "/split",
            "/float",
            "/close",
            "/tabnew",
            "/tabnext",
            "/tabprev",
            "/buffer",
            "/window",
            "/agent-default",
        ];
        let mut ui = Ui::new(magumu_session_api::Snapshot::default());
        let windows = ui.desktop.windows().count();
        let focused = ui.desktop.focused();
        for name in removed {
            assert!(!ui.commands.iter().any(|entry| entry.name == name));
            assert!(crate::commands::builtin_syntax(name).is_none());
            let pane = ui.pane();
            pane.editor.insert(name);
            assert!(
                pane.completion
                    .candidates(&pane.editor)
                    .iter()
                    .all(|entry| entry.name != name)
            );
            pane.editor.take();
            assert!(matches!(
                ui.command(name.into()),
                Err(magumu_session_api::Error::InvalidArguments(message))
                    if message
                        == format!("未知命令 {name}，请输入 /help 查看可用命令")
            ));
            assert_eq!(ui.desktop.windows().count(), windows);
            assert_eq!(ui.desktop.focused(), focused);
            assert!(!ui.quitting);
            assert!(ui.snapshot.tasks.is_empty());
        }
    }
    proptest::proptest! {
        #[test]
        fn agent_creation_preserves_default_and_explicit_role_selection(
            name in "[a-zA-Z][a-zA-Z0-9]{0,20}",
            default_role in "default_[a-z]{1,16}",
            explicit_role in "explicit_[a-z]{1,16}",
            model in "provider/[a-z]{1,16}",
        ) {
            let mut ui = Ui::new(magumu_session_api::Snapshot::default());
            ui.default_role = Some(default_role.clone());
            let command = ui.command(format!("/agent {name}")).unwrap();
            proptest::prop_assert!(matches!(
                command,
                Some(Command::CreateAgent {
                    name: actual_name, role, model, ..
                }) if actual_name == name && role == default_role
                    && model.is_empty()
            ), "普通创建须采用冻结默认角色和默认模型选择器");
            let text = format!("/agent {name} {explicit_role} {model}");
            let command = ui.command(text).unwrap();
            proptest::prop_assert!(matches!(
                command,
                Some(Command::CreateAgent {
                    name: actual_name, role, model: actual_model, ..
                }) if actual_name == name && role == explicit_role
                    && actual_model == model
            ), "显式创建须保留角色与模型参数");
            proptest::prop_assert!(ui.snapshot.agents.is_empty());
            proptest::prop_assert!(ui.snapshot.tasks.is_empty());
            proptest::prop_assert!(ui.snapshot.runs.is_empty());
        }
    }
    #[test]
    fn slash_candidates_select_without_executing_and_escape_restores_history() {
        let mut ui = Ui::new(magumu_session_api::Snapshot::default());
        ui.pane().editor.insert("/task");
        assert!(press(&mut ui, KeyCode::Down).is_none());
        assert!(press(&mut ui, KeyCode::Enter).is_none());
        assert_eq!(ui.pane().editor.text, "/taskdep ");
        assert!(!ui.quitting);
        ui.pane().editor.take();
        ui.pane().editor.insert("/help");
        assert!(press(&mut ui, KeyCode::Tab).is_none());
        assert!(!ui.quitting);
        assert_eq!(ui.pane().editor.text, "/help ");
        press(&mut ui, KeyCode::Enter);
        assert!(!ui.quitting);
        assert!(ui.message.contains("/help"));
        key_action(
            &mut ui,
            crossterm::event::KeyEvent::new(
                KeyCode::Char('d'),
                KeyModifiers::CONTROL,
            ),
        )
        .unwrap();
        assert!(ui.quitting);

        let mut ui = Ui::new(magumu_session_api::Snapshot::default());
        ui.pane().editor.insert("older draft");
        ui.pane().editor.take();
        ui.pane().editor.insert("/mo");
        press(&mut ui, KeyCode::Esc);
        let pane = ui.pane();
        assert!(pane.completion.candidates(&pane.editor).is_empty());
        assert_eq!(pane.editor.text, "/mo");
        press(&mut ui, KeyCode::Up);
        assert_eq!(ui.pane().editor.text, "older draft");
    }
    #[test]
    fn slash_popup_renders_description_usage_and_selection_at_small_sizes() {
        for (width, height) in [(30, 8), (48, 12), (80, 24), (120, 32)] {
            let mut terminal = Terminal::new(
                ratatui::backend::TestBackend::new(width, height),
            )
            .unwrap();
            let mut ui = Ui::new(magumu_session_api::Snapshot::default());
            ui.pane().editor.insert("/mo");
            {
                let area = terminal.get_frame().area();
                prepare(&mut ui, area);
                terminal.draw(|frame| render(frame, &ui))
            }
            .unwrap();
            if width >= 48 && height >= 12 {
                let text = terminal
                    .backend()
                    .buffer()
                    .content
                    .iter()
                    .map(|c| c.symbol())
                    .collect::<String>();
                // 缓冲区的宽字符续格可能为空格，比较时排除占位空白
                let visible = text
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect::<String>();
                assert!(visible.contains("斜杠命令"));
                assert!(visible.contains("切换模型"));
                assert!(visible.contains("用法：/model"));
                assert!(visible.contains("default"));
                assert!(!text.contains("/taskdep"));
            }
        }
    }
    #[test]
    fn view_shortcuts_use_alt_digits_and_leave_function_keys_unbound() {
        let mut ui = Ui::new(magumu_session_api::Snapshot::default());
        ui.pane().editor.insert("未发送草稿");
        let original_tab = ui.desktop.active_tab();
        let original_window = ui.desktop.focused();
        let original_layout =
            ui.desktop.tab(original_tab.unwrap()).unwrap().clone();
        for (digit, tab) in [
            ('1', View::Agents),
            ('2', View::Tasks),
            ('3', View::Inbox),
            ('4', View::Components),
        ] {
            assert!(
                key_action(
                    &mut ui,
                    crossterm::event::KeyEvent::new(
                        KeyCode::Char(digit),
                        KeyModifiers::ALT
                    )
                )
                .unwrap()
                .is_none()
            );
            assert_eq!(ui.view, View::Agents);
            let target = ui.default_view_window.unwrap();
            let buffer = ui.desktop.window(target).unwrap().buffer;
            assert_eq!(
                ui.desktop.buffer(buffer).unwrap().content.kind.view(),
                Some(tab)
            );
            assert_eq!(ui.desktop.active_tab(), original_tab);
            assert_eq!(ui.desktop.focused(), original_window);
            assert_eq!(
                ui.desktop.tab(original_tab.unwrap()),
                Some(&original_layout)
            );
            ui.select_view(View::Agents).unwrap();
            assert_eq!(ui.pane().editor.text, "未发送草稿");
            ui.select_view(tab).unwrap();
            for index in 1..=4 {
                assert!(
                    key_action(
                        &mut ui,
                        crossterm::event::KeyEvent::new(
                            KeyCode::F(index),
                            KeyModifiers::NONE
                        )
                    )
                    .unwrap()
                    .is_none()
                );
                assert_eq!(ui.view, View::Agents);
                assert!(
                    ui.desktop
                        .focused()
                        .and_then(|id| ui.desktop.active_member(id))
                        .is_some_and(|w| matches!(
                            w.mode,
                            framework::WindowMode::Tiled
                        ))
                );
                assert_eq!(ui.pane().editor.text, "未发送草稿");
            }
        }
        ui.select_view(View::Agents).unwrap();
        ui.focus_editor().unwrap();
        ui.pane().editor.take();
        key_action(
            &mut ui,
            crossterm::event::KeyEvent::new(
                KeyCode::Char('1'),
                KeyModifiers::NONE,
            ),
        )
        .unwrap();
        assert_eq!(ui.pane().editor.text, "1");
    }
    #[test]
    fn focus_preserves_drafts_and_cancel_uses_authoritative_agent_scope() {
        let mut snapshot = magumu_session_api::Snapshot::default();
        for id in [1, 2] {
            snapshot.agents.insert(
                id,
                magumu_session_api::Agent {
                    backend: None,
                    id,
                    name: format!("agent{id}"),
                    role: "reviewer".into(),
                    model: "demo".into(),
                    workspace: std::path::PathBuf::from("."),
                    session: id,
                    current: None,
                    queue: vec![],
                    revision: 0,
                    enabled: true,
                },
            );
        }
        let mut ui = Ui::new(snapshot);
        ui.pane().editor.insert("first draft");
        ui.navigate(1);
        ui.pane().editor.insert("second draft");
        ui.navigate(-1);
        assert_eq!(ui.pane().editor.text, "first draft");
        ui.pane().editor.take();
        assert!(matches!(
            key_action(
                &mut ui,
                crossterm::event::KeyEvent::new(
                    KeyCode::Char('c'),
                    KeyModifiers::CONTROL
                )
            )
            .unwrap(),
            Some(Command::CancelCurrent { agent: 1 })
        ));
    }
    #[test]
    fn renders_narrow_and_full_screen() {
        for (width, height) in [(30, 8), (100, 30)] {
            let backend = ratatui::backend::TestBackend::new(width, height);
            let mut terminal = Terminal::new(backend).unwrap();
            let mut ui = Ui::new(magumu_session_api::Snapshot::default());
            {
                let area = terminal.get_frame().area();
                prepare(&mut ui, area);
                terminal.draw(|f| render(f, &ui))
            }
            .unwrap();
            let text = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|c| c.symbol())
                .collect::<String>();
            assert!(text.to_lowercase().contains("magumu"));
        }
    }
    #[test]
    fn drafts_are_independent_and_commands_are_revisioned() {
        let mut ui = Ui::new(magumu_session_api::Snapshot::default());
        assert!(ui.command("/assign nonsense".into()).is_err());
        ui.pane().editor.insert("draft");
        let paste = "one\ntwo";
        ui.pane().editor.insert(paste);
        assert!(ui.pane().editor.text.contains(paste));
    }
}
pub mod diagram;
