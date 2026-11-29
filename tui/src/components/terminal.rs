//! 唯一拥有终端后端的组件；扩展只提供数据，不拿Frame或stdout
use super::desktop::DesktopSession;
use composition_compat::{
    Contract, Effect, ExportObject, GuestContext, LocalExecutor, Object, Value as Wire,
    component_interface,
};
use crossterm::{
    event::{DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture},
    execute,
    terminal::{EnterAlternateScreen, enable_raw_mode},
};
use magumu_agent::{Error, Result};
use ratatui::{Terminal, backend::CrosstermBackend};
use std::{
    cell::RefCell,
    io::{Stdout, stdout},
    rc::Rc,
};
pub(super) const INTERFACE: &str = "ui.terminal/v2";
type TerminalSlot = Rc<RefCell<Option<TerminalState>>>;
struct TerminalState {
    terminal: Terminal<CrosstermBackend<Stdout>>,
    graphics: crate::images::terminal::Graphics,
    // 字段按声明顺序释放，图像删除须在恢复备用屏幕之前完成。
    _guard: crate::Guard,
}
fn contract() -> Contract {
    TerminalService::contract()
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("终端组件调用失败：{error}"))
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::Script(error.to_string())
}
pub(super) struct TerminalService {
    mouse_capture: std::cell::Cell<bool>,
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
        let sequence =
            super::clipboard::terminal::sequence(&text).map_err(|error| error.to_string());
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
                state
                    .graphics
                    .paint(frame, &places, crate::render::theme(&ui).style("ui.muted"));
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
) -> composition_compat::Result<Object> {
    enable_raw_mode().map_err(foreign)?;
    let guard = crate::Guard;
    execute!(
        stdout(),
        EnterAlternateScreen,
        EnableBracketedPaste,
        EnableMouseCapture
    )
    .map_err(foreign)?;
    let terminal = Terminal::new(CrosstermBackend::new(stdout())).map_err(foreign)?;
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
    Rc::new(TerminalService {
        terminal,
        state,
        mouse_capture: std::cell::Cell::new(true),
    })
    .export(&executor, owner)
}
#[derive(composition_host::Component)]
#[component(contracts=vec![contract()],exports_async=activate_terminal)]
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
    Ok(vec![
        activate(
            owner,
            executor,
            instance.state.clone(),
            instance.graphics.clone(),
        )
        .await?,
    ])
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
    service: composition_host::Service,
}
impl TerminalClient {
    /// 在UI根下安装真实终端，启用raw/备用屏幕/鼠标/括号粘贴并注册恢复回执
    pub async fn mount(desktop: &DesktopSession) -> Result<Self> {
        let application = desktop.application();
        let state = desktop.state();
        let mut graphics =
            crate::images::terminal::Graphics::new(state.borrow().image_settings.clone());
        graphics.store = state.borrow().image_store.clone();
        let changed = graphics.subscribe();
        let graphics = Rc::new(RefCell::new(Some(graphics)));
        let root = desktop.root_context();
        let service = application
            .install_in::<TerminalAssembly>(&root, TerminalAssemblyInputs { state, graphics })
            .await
            .and_then(composition_host::InstalledComponent::into_service)
            .map_err(bridge)?;
        let scope = application
            .scope_in(&root, "terminal.client", vec![INTERFACE.into()])
            .await
            .map_err(bridge)?;
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let client = TerminalServiceClient::new(object, scope.context()).map_err(bridge)?;
        Ok(Self {
            changed,
            scope,
            client,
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
        let clipboard_output = std::result::Result::<(), String>::shape(&mut types);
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
