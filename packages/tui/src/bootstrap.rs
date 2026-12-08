//! 首屏之后推进宿主启动；受限阶段和业务阶段共享终端与 Desktop。
use crate::{
    Bindings,
    components::{DesktopSession, InputAction, TerminalClient},
};
use composition_host::Application;
use crossterm::event::{Event, EventStream, KeyEventKind};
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
    if !std::io::stdin().is_terminal() || !stdout().is_terminal() {
        return Err(Error::Configuration(
            "TUI requires a terminal; use --headless for redirected IO".into(),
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
        let client =
            bootstrap_loop(&ui, &terminal, bootstrap(ui.clone())).await?;
        let Some(client) = client else {
            terminal.close().await?;
            return Ok(());
        };
        crate::run_desktop(
            client,
            ui.clone(),
            |_| std::future::ready(Ok(())),
            started,
            Some(terminal),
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

async fn bootstrap_loop<Fut>(
    ui: &DesktopSession,
    terminal: &TerminalClient,
    bootstrap: Fut,
) -> Result<Option<Client>>
where
    Fut: Future<Output = Result<Client>>,
{
    let mut bootstrap = std::pin::pin!(bootstrap);
    let mut completed = false;
    let mut failure = None;
    let mut input = EventStream::new();
    let mut changes = ui.subscribe();
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(34));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut dirty = true;
    let mut drawing: Option<
        std::pin::Pin<Box<dyn Future<Output = Result<()>> + '_>>,
    > = None;
    loop {
        tokio::select! {
            result = &mut bootstrap, if !completed => {
                match result {
                    Ok(client) => {
                        if let Some(drawing) = drawing.take() {
                            drawing.await?;
                        }
                        return Ok(Some(client));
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
            event = input.next() => match event {
                Some(Ok(Event::Key(key)))
                    if key.kind == KeyEventKind::Press => {
                    if ui.is_quit_key(key) {
                        return failure.map_or(Ok(None), Err);
                    }
                    // 物理键仍经全局解析和受管输入；启动前拒绝业务提交。
                    let reply = ui.dispatch(InputAction::Key(key)).await?;
                    if reply.quitting {
                        return failure.map_or(Ok(None), Err);
                    }
                    dirty = true;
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
            _ = changes.changed() => { dirty = true; }
            result = async { drawing.as_mut().unwrap().await },
                if drawing.is_some() => {
                result?;
                drawing = None;
            }
            _ = tick.tick(), if dirty && drawing.is_none() => {
                // 准备可等待装配中的服务，宿主启动 future 必须同时推进。
                drawing = Some(Box::pin(draw(ui, terminal)));
                dirty = false;
            }
        }
    }
}
