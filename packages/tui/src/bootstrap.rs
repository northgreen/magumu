//! 首屏之后推进宿主启动；受限阶段和业务阶段共享终端与 Desktop。
use crate::{
    Bindings,
    components::{DesktopSession, InputAction, TerminalClient},
    input_dispatch::InputHandoff,
};
use composition_host::Application;
use crossterm::event::{Event, KeyEventKind};
use futures_util::StreamExt;
use magumu_session_api::{Client, Error, Result};
use std::{
    future::Future,
    io::{IsTerminal, stdout},
};

/// 在真实主界面的首屏之后运行一次宿主装配，随后接入真实 Client。
///
/// 关闭时先释放装配 future，再回收 Desktop 所有权根及终端。
/// 装配失败保留基础界面，错误通过状态栏显示，直到用户关闭。
pub async fn run_with_bootstrap<F, Fut>(
    application: Application,
    bindings: Bindings,
    bootstrap: F,
) -> Result<()>
where
    F: FnOnce(DesktopSession) -> Fut,
    Fut: Future<Output = Result<Client>>,
{
    run_bootstrap_in_application(application, bindings, move |ui| async move {
        bootstrap(ui).await.map(|_| ())
    })
    .await
}

/// 在UI本地Application的首屏之后推进宿主装配，完成后进入业务循环。
///
/// 宿主通过DesktopSession接入拥有型快照；关闭先释放装配future再回收UI。
/// 装配失败保留基础界面和错误反馈，直到用户关闭。
pub async fn run_bootstrap_in_application<F, Fut>(
    application: Application,
    bindings: Bindings,
    bootstrap: F,
) -> Result<()>
where
    F: FnOnce(DesktopSession) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    if !std::io::stdin().is_terminal() || !stdout().is_terminal() {
        return Err(Error::Configuration(
            "当前标准输入/输出不是交互终端，请改用 --headless 模式运行".into(),
        ));
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        crate::restore();
        previous(info);
    }));
    let started = std::time::Instant::now();
    let ui = DesktopSession::mount_bootstrap(&application, bindings).await?;
    ui.configure_project_trust("项目：受限".into());
    let result = async {
        let terminal = TerminalClient::mount(&ui).await?;
        draw(&ui, &terminal).await?;
        crate::startup_stage("bootstrap.first_frame", started);
        // 装配直到首屏提交后才创建；确认面板由这个 future 请求。
        let mut input = InputHandoff::default();
        let ready =
            bootstrap_loop(&ui, &terminal, &mut input, bootstrap(ui.clone()))
                .await?;
        let Some(()) = ready else {
            terminal.close().await?;
            return Ok(());
        };
        crate::run_desktop(
            application,
            ui.clone(),
            |_| std::future::ready(Ok(())),
            started,
            Some(terminal),
            Some(input),
        )
        .await
    }
    .await;
    let cleanup = ui.close().await;
    result.and(cleanup)
}

async fn draw(ui: &DesktopSession, terminal: &TerminalClient) -> Result<()> {
    let (width, height) = terminal.size().await?;
    ui.dispatch(InputAction::Prepare { width, height }).await?;
    terminal.draw().await
}

async fn bootstrap_loop<Fut, T>(
    ui: &DesktopSession,
    terminal: &TerminalClient,
    input: &mut InputHandoff,
    bootstrap: Fut,
) -> Result<Option<T>>
where
    Fut: Future<Output = Result<T>>,
{
    bootstrap_events(
        ui,
        &mut input.events,
        &mut input.calls,
        &mut input.replies,
        bootstrap,
        || draw(ui, terminal),
    )
    .await
}

/// 同一事件泵在启动与交接期间继续轮询输入、绘制和退出。
pub(crate) async fn bootstrap_events<Fut, T, S, D, Draw>(
    ui: &DesktopSession,
    events: &mut S,
    calls: &mut crate::input_dispatch::InputDispatch,
    replies: &mut Vec<crate::components::InputReply>,
    bootstrap: Fut,
    draw: D,
) -> Result<Option<T>>
where
    Fut: Future<Output = Result<T>>,
    S: futures_util::Stream<Item = std::io::Result<Event>> + Unpin,
    D: Fn() -> Draw,
    Draw: Future<Output = Result<()>>,
{
    let mut bootstrap = std::pin::pin!(bootstrap);
    let mut completed = false;
    let mut failure = None;
    let mut ready = None;
    let mut changes = ui.subscribe();
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(34));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut dirty = true;
    let mut drawing: Option<
        std::pin::Pin<Box<dyn Future<Output = Result<()>> + '_>>,
    > = None;
    loop {
        // 已开始的绘制继续与退出和输入共同推进；完成后整批转移在途输入。
        if ready.is_some() && drawing.is_none() {
            return Ok(ready);
        }
        tokio::select! {
            result = &mut bootstrap, if !completed => {
                match result {
                    Ok(output) => {
                        ready = Some(output);
                        completed = true;
                    },
                    Err(error) => {
                        ui.input_notice(
                            crate::notifications::Level::Error,
                            format!("启动失败：{error}"),
                        );
                        failure = Some(error);
                        completed = true;
                        dirty = true;
                    }
                }
            }
            event = events.next() => match event {
                Some(Ok(Event::Key(key)))
                    if key.kind == KeyEventKind::Press => {
                    if ui.is_quit_key(key) {
                        return failure.map_or(Ok(None), Err);
                    }
                    crate::enqueue_input(
                        calls, ui, InputAction::Key(key),
                    );
                }
                Some(Ok(Event::Paste(text))) => {
                    crate::enqueue_input(
                        calls, ui, InputAction::Paste(text),
                    );
                }
                Some(Ok(Event::Mouse(event))) => {
                    crate::enqueue_input(
                        calls, ui, InputAction::Mouse(event),
                    );
                }
                Some(Ok(Event::Resize(..))) => { dirty = true; }
                Some(Ok(Event::FocusGained)) => {
                    ui.state().borrow_mut().terminal_focus_changed(true);
                }
                Some(Ok(Event::FocusLost)) => {
                    ui.state().borrow_mut().terminal_focus_changed(false);
                }
                Some(Err(error)) => return Err(Error::Io(error.to_string())),
                None => return failure.map_or(Ok(None), Err),
                _ => {},
            },
            completion = calls.next(),
                if !calls.is_empty() && replies.len() < 16 => {
                calls.progressed(ui);
                if let Ok(reply) = completion.result {
                    if reply.quitting {
                        return failure.map_or(Ok(None), Err);
                    }
                    if reply.command.is_some() {
                        replies.push(reply);
                    }
                }
                dirty = true;
            }
            _ = changes.changed() => { dirty = true; }
            result = async { drawing.as_mut().unwrap().await },
                if drawing.is_some() => {
                result?;
                drawing = None;
            }
            _ = tick.tick() => {
                if let Some(notice) = calls.waiting_notice() {
                    ui.input_notice(crate::notifications::Level::Info, notice);
                    dirty = true;
                }
                // 准备可等待装配中的服务，宿主启动 future 必须同时推进。
                if dirty && drawing.is_none() {
                    drawing = Some(Box::pin(draw()));
                    dirty = false;
                }
            }
        }
    }
}
