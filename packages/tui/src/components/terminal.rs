//! 唯一拥有终端后端的组件；扩展只提供数据，不拿Frame或stdout
mod backend;
use super::desktop::DesktopSession;
use backend::QuietBackend;
use composition_compat::{
    Contract, Effect, ExportObject, GuestContext, LocalExecutor, Object,
    Value as Wire, component_interface,
};
use crossterm::{
    event::{
        DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
        EnableFocusChange, EnableMouseCapture,
    },
    execute,
    terminal::{EnterAlternateScreen, enable_raw_mode},
};
use magumu_session_api::{Error, Result};
use ratatui::{Terminal, backend::CrosstermBackend};
use std::{
    cell::RefCell,
    io::{Stdout, stdout},
    rc::Rc,
};
pub(super) const INTERFACE: &str = "ui.terminal/v2";
type TerminalSlot = Rc<RefCell<Option<TerminalState>>>;
struct TerminalState {
    terminal: Terminal<QuietBackend<CrosstermBackend<Stdout>>>,
    graphics: crate::images::terminal::Graphics,
    // 字段按声明顺序释放，图像删除须在恢复备用屏幕之前完成。
    _guard: crate::Guard,
}
fn contract() -> Contract {
    TerminalService::contract()
}
const EDITOR_INTERFACE: &str = "ui.external_editor_terminal/v1";
struct ExternalEditorService {
    terminal: TerminalSlot,
    mouse_capture: Rc<std::cell::Cell<bool>>,
}
struct ResumeTerminal {
    terminal: TerminalSlot,
    mouse: bool,
    active: bool,
}
impl ResumeTerminal {
    fn resume(&mut self) -> std::io::Result<()> {
        if !self.active {
            return Ok(());
        }
        if self.terminal.borrow().is_none() {
            self.active = false;
            return Ok(());
        }
        enable_raw_mode()?;
        execute!(
            stdout(),
            EnterAlternateScreen,
            EnableBracketedPaste,
            EnableFocusChange
        )?;
        if self.mouse {
            execute!(stdout(), EnableMouseCapture)?;
        }
        if let Some(terminal) = self.terminal.borrow_mut().as_mut() {
            terminal.terminal.backend_mut().invalidate();
            // Fullscreen resize invalidates both frame buffers without a DSR cursor
            // query competing with Crossterm's event reader after suspension.
            let size = terminal.terminal.size()?;
            terminal.terminal.resize(ratatui::layout::Rect::new(
                0,
                0,
                size.width,
                size.height,
            ))?;
        }
        self.active = false;
        Ok(())
    }
}
impl Drop for ResumeTerminal {
    fn drop(&mut self) {
        let _ = self.resume();
    }
}
#[component_interface(
    namespace = "ui",
    name = "external_editor_terminal",
    version = 1
)]
impl ExternalEditorService {
    pub async fn edit(
        &self,
        argv: Vec<String>,
        text: String,
    ) -> composition_compat::Result<
        std::result::Result<String, crate::external_editor::Failure>,
    > {
        use crate::external_editor::{Failure, Temporary};
        use crossterm::{
            event::DisableBracketedPaste,
            terminal::{LeaveAlternateScreen, disable_raw_mode},
        };
        if self.terminal.borrow().is_none() {
            return Err(composition_compat::Error::Closed);
        }
        let Some(program) = argv.first().filter(|p| !p.trim().is_empty())
        else {
            return Ok(Err(Failure::InvalidFile));
        };
        let draft = match Temporary::create(&text) {
            Ok(draft) => draft,
            Err(error) => return Ok(Err(error)),
        };
        #[cfg(unix)]
        let mut interrupt = match tokio::signal::unix::signal(
            tokio::signal::unix::SignalKind::interrupt(),
        ) {
            Ok(signal) => signal,
            Err(error) => return Ok(Err(Failure::Io(error.to_string()))),
        };
        let mut resume = ResumeTerminal {
            terminal: self.terminal.clone(),
            mouse: self.mouse_capture.get(),
            active: true,
        };
        let suspend = (|| -> std::io::Result<()> {
            if let Some(terminal) = self.terminal.borrow_mut().as_mut() {
                terminal.graphics.prune(&[], &mut stdout());
            }
            disable_raw_mode()?;
            execute!(
                stdout(),
                DisableBracketedPaste,
                DisableFocusChange,
                DisableMouseCapture,
                LeaveAlternateScreen,
                crossterm::cursor::Show
            )
        })();
        let result = if let Err(error) = suspend {
            Err(Failure::Io(error.to_string()))
        } else {
            match tokio::process::Command::new(program)
                .args(&argv[1..])
                .arg(&draft.path)
                .stdin(std::process::Stdio::inherit())
                .stdout(std::process::Stdio::inherit())
                .stderr(std::process::Stdio::inherit())
                .kill_on_drop(true)
                .spawn()
            {
                Ok(mut child) => {
                    let cancelled = async {
                        #[cfg(unix)]
                        {
                            interrupt.recv().await;
                        }
                        #[cfg(not(unix))]
                        {
                            let _ = tokio::signal::ctrl_c().await;
                        }
                    };
                    tokio::select! {
                        status = child.wait() => match status {
                            Ok(status) if status.success() => draft.read(),
                            Ok(status) => match status.code() {
                                Some(code) => Err(Failure::Exit(code)),
                                None => Err(Failure::Cancelled),
                            },
                            Err(error) => Err(Failure::Io(error.to_string())),
                        },
                        _ = cancelled => {
                            let _ = child.kill().await;
                            let _ = child.wait().await;
                            Err(Failure::Cancelled)
                        }
                    }
                }
                Err(error) => Err(Failure::Io(error.to_string())),
            }
        };
        if let Err(error) = resume.resume() {
            return Ok(Err(Failure::Restore(error.to_string())));
        }
        Ok(result)
    }
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("终端组件调用失败：{error}"))
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::Script(error.to_string())
}
pub(super) struct TerminalService {
    mouse_capture: Rc<std::cell::Cell<bool>>,
    terminal: TerminalSlot,
    state: Rc<RefCell<crate::Ui>>,
}
#[component_interface(namespace = "ui", name = "terminal", version = 2)]
impl TerminalService {
    /// 切换应用鼠标捕获；关闭后终端可原生拖选，键盘保持可用。
    pub fn toggle_mouse(&self) -> composition_compat::Result<bool> {
        let enabled = !self.mouse_capture.get();
        if enabled {
            execute!(stdout(), EnableMouseCapture).map_err(foreign)?;
        } else {
            execute!(stdout(), DisableMouseCapture).map_err(foreign)?;
        }
        self.mouse_capture.set(enabled);
        Ok(enabled)
    }
    /// 显式复制专用：编码并输出有界OSC52，不支持终端剪贴板读取。
    pub fn write_clipboard(
        &self,
        text: String,
    ) -> composition_compat::Result<std::result::Result<(), String>> {
        use std::io::Write;
        let slot = self.terminal.borrow();
        if slot.is_none() {
            return Err(composition_compat::Error::Closed);
        }
        let sequence = super::clipboard::terminal::sequence(&text)
            .map_err(|error| error.to_string());
        Ok(sequence.and_then(|sequence| {
            let mut output = stdout().lock();
            output
                .write_all(sequence.as_bytes())
                .and_then(|_| output.flush())
                .map_err(|error| error.to_string())
        }))
    }
    pub fn size(&self) -> composition_compat::Result<(u16, u16)> {
        let mut slot = self.terminal.borrow_mut();
        let terminal = &mut slot
            .as_mut()
            .ok_or(composition_compat::Error::Closed)?
            .terminal;
        terminal.autoresize().map_err(foreign)?;
        let area = terminal.get_frame().area();
        Ok((area.width, area.height))
    }
    pub fn draw(&self) -> composition_compat::Result<()> {
        let mut slot = self.terminal.borrow_mut();
        let state = slot.as_mut().ok_or(composition_compat::Error::Closed)?;
        let area = state.terminal.get_frame().area();
        let ui = self.state.borrow();
        let places = crate::images::geometry::visible(&ui, area);
        state.graphics.prune(&places, &mut stdout());
        state.graphics.prepare(&places);
        state
            .terminal
            .draw(|frame| {
                crate::render::render(frame, &ui);
                state.graphics.paint(
                    frame,
                    &places,
                    crate::render::theme(&ui).style("ui.muted"),
                );
            })
            .map_err(foreign)?;
        Ok(())
    }
}
async fn activate(
    owner: GuestContext,
    executor: LocalExecutor,
    state: Rc<RefCell<crate::Ui>>,
    graphics: Rc<RefCell<Option<crate::images::terminal::Graphics>>>,
) -> composition_compat::Result<Vec<Object>> {
    enable_raw_mode().map_err(foreign)?;
    let guard = crate::Guard;
    execute!(
        stdout(),
        EnterAlternateScreen,
        EnableBracketedPaste,
        EnableFocusChange,
        EnableMouseCapture
    )
    .map_err(foreign)?;
    let backend = QuietBackend::new(CrosstermBackend::new(stdout()));
    let terminal = Terminal::new(backend).map_err(foreign)?;
    let mut graphics = graphics
        .borrow_mut()
        .take()
        .ok_or(composition_compat::Error::Closed)?;
    graphics.detect();
    let terminal = Rc::new(RefCell::new(Some(TerminalState {
        terminal,
        graphics,
        _guard: guard,
    })));
    register_cleanup(&owner, &executor, terminal.clone()).await?;
    let mouse_capture = Rc::new(std::cell::Cell::new(true));
    let editor = Rc::new(ExternalEditorService {
        terminal: terminal.clone(),
        mouse_capture: mouse_capture.clone(),
    })
    .export(&executor, owner.clone())?;
    let terminal = Rc::new(TerminalService {
        terminal,
        state,
        mouse_capture,
    })
    .export(&executor, owner)?;
    Ok(vec![terminal, editor])
}
#[derive(composition_host::Component)]
#[component(contracts=vec![contract(), ExternalEditorService::contract()],exports_async=activate_terminal)]
struct TerminalAssembly {
    #[inject]
    _desktop: super::desktop_service::DesktopApiClient,
    #[input]
    state: Rc<RefCell<crate::Ui>>,
    #[input]
    graphics: Rc<RefCell<Option<crate::images::terminal::Graphics>>>,
}
async fn activate_terminal(
    instance: Rc<TerminalAssembly>,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Vec<Object>> {
    activate(
        owner,
        executor,
        instance.state.clone(),
        instance.graphics.clone(),
    )
    .await
}
async fn register_cleanup(
    owner: &GuestContext,
    executor: &LocalExecutor,
    terminal: TerminalSlot,
) -> composition_compat::Result<()> {
    let cleanup = executor.endpoint(move |_, _| {
        let terminal = terminal.clone();
        Box::pin(async move {
            Ok(Effect::new(
                Wire::Null,
                Box::new(move |_| {
                    Box::pin(async move {
                        let state = terminal.borrow_mut().take();
                        if let Some(mut state) = state {
                            state.graphics.finish().await;
                        }
                        Ok(())
                    })
                }),
            ))
        })
    })?;
    owner.invoke(cleanup, Wire::Null).await?;
    Ok(())
}
/// 可信宿主终端客户端；终端后端和恢复Guard由受管服务唯一持有
pub struct TerminalClient {
    changed: tokio::sync::watch::Receiver<u64>,
    scope: composition_host::Scope,
    client: TerminalServiceClient,
    editor: ExternalEditorServiceClient,
    service: composition_host::InstalledComponent,
}
impl TerminalClient {
    /// 在UI根下安装真实终端，启用raw/备用屏幕/鼠标/括号粘贴并注册恢复回执
    pub async fn mount(desktop: &DesktopSession) -> Result<Self> {
        let application = desktop.application();
        let state = desktop.state();
        let graphics =
            crate::images::terminal::Graphics::for_ui(&state.borrow());
        let changed = graphics.subscribe();
        let graphics = Rc::new(RefCell::new(Some(graphics)));
        let root = desktop.root_context();
        let service = application
            .install_in::<TerminalAssembly>(
                &root,
                TerminalAssemblyInputs { state, graphics },
            )
            .await
            .map_err(bridge)?;
        let scope = application
            .scope_in(
                &root,
                "terminal.client",
                vec![INTERFACE.into(), EDITOR_INTERFACE.into()],
            )
            .await
            .map_err(bridge)?;
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let client = TerminalServiceClient::new(object, scope.context())
            .map_err(bridge)?;
        let editor = ExternalEditorServiceClient::new(
            scope.require(EDITOR_INTERFACE).await.map_err(bridge)?,
            scope.context(),
        )
        .map_err(bridge)?;
        Ok(Self {
            changed,
            scope,
            client,
            editor,
            service,
        })
    }
    /// 图像后台准备完成通知，不增加高频轮询。
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changed.clone()
    }
    /// 同步终端尺寸后返回(列数, 行数)；关闭或IO失败转Protocol
    pub async fn size(&self) -> Result<(u16, u16)> {
        self.client.size().await.map_err(bridge)
    }
    /// 绘制只读已准备UI，不调用内容提供者；终端IO失败转Protocol
    pub async fn draw(&self) -> Result<()> {
        self.client.draw().await.map_err(bridge)
    }
    pub(crate) async fn edit(
        &self,
        argv: Vec<String>,
        text: String,
    ) -> Result<std::result::Result<String, crate::external_editor::Failure>>
    {
        self.editor.edit(argv, text).await.map_err(bridge)
    }
    /// 先关客户端Scope再退役终端服务，Drop恢复终端模式和光标
    pub async fn close(self) -> Result<()> {
        self.scope.close().await.map_err(bridge)?;
        self.service.retire().await.map_err(bridge)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{ComponentValue, InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn generated_terminal_documents_clipboard_and_mouse_contract() {
        let mut types = BTreeMap::new();
        let clipboard_output =
            std::result::Result::<(), String>::shape(&mut types);
        let previous = Contract {
            interface: InterfaceId {
                namespace: "ui".into(),
                name: "terminal".into(),
                major: 2,
            },
            types,
            methods: BTreeMap::from([
                (
                    "toggle_mouse".into(),
                    Method {
                        arguments: vec![],
                        output: Shape::Bool,
                    },
                ),
                (
                    "write_clipboard".into(),
                    Method {
                        arguments: vec![Shape::String],
                        output: clipboard_output,
                    },
                ),
                (
                    "size".into(),
                    Method {
                        arguments: vec![],
                        output: Shape::Tuple(vec![
                            Shape::Integer {
                                signed: false,
                                bits: 16
                            };
                            2
                        ]),
                    },
                ),
                (
                    "draw".into(),
                    Method {
                        arguments: vec![],
                        output: Shape::Null,
                    },
                ),
            ]),
        };
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
