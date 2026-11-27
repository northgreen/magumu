//! 唯一拥有终端后端的组件；扩展只提供数据，不拿Frame或stdout
use super::desktop::DesktopSession;
use composition_compat::{
    Contract, Effect, ExportObject, GuestContext, LocalExecutor, Object, Value as Wire,
    component_interface,
};
use crossterm::{
    event::{EnableBracketedPaste, EnableMouseCapture},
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
const INTERFACE: &str = "ui.terminal/v1";
type TerminalSlot = Rc<RefCell<Option<(Terminal<CrosstermBackend<Stdout>>, crate::Guard)>>>;
fn contract() -> Contract {
    TerminalService::contract()
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("终端组件调用失败：{error}"))
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::Script(error.to_string())
}
struct TerminalService {
    terminal: TerminalSlot,
    state: Rc<RefCell<crate::Ui>>,
}
#[component_interface(namespace = "ui", name = "terminal", version = 1)]
impl TerminalService {
    pub fn size(&self) -> composition_compat::Result<(u16, u16)> {
        let mut slot = self.terminal.borrow_mut();
        let (terminal, _) = slot.as_mut().ok_or(composition_compat::Error::Closed)?;
        terminal.autoresize().map_err(foreign)?;
        let area = terminal.get_frame().area();
        Ok((area.width, area.height))
    }
    pub fn draw(&self) -> composition_compat::Result<()> {
        let mut slot = self.terminal.borrow_mut();
        let (terminal, _) = slot.as_mut().ok_or(composition_compat::Error::Closed)?;
        terminal
            .draw(|frame| crate::render::render(frame, &self.state.borrow()))
            .map_err(foreign)?;
        Ok(())
    }
}
async fn activate(
    owner: GuestContext,
    executor: LocalExecutor,
    state: Rc<RefCell<crate::Ui>>,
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
    let terminal = Rc::new(RefCell::new(Some((terminal, guard))));
    register_cleanup(&owner, &executor, terminal.clone()).await?;
    Rc::new(TerminalService { terminal, state }).export(&executor, owner)
}
#[derive(composition_host::Component)]
#[component(contracts=vec![contract()],exports_async=activate_terminal)]
struct TerminalAssembly {
    #[inject]
    _desktop: super::desktop_service::DesktopApiClient,
    #[input]
    state: Rc<RefCell<crate::Ui>>,
}
async fn activate_terminal(
    instance: Rc<TerminalAssembly>,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Vec<Object>> {
    Ok(vec![
        activate(owner, executor, instance.state.clone()).await?,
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
                        terminal.borrow_mut().take();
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
    scope: composition_host::Scope,
    client: TerminalServiceClient,
    service: composition_host::Service,
}
impl TerminalClient {
    /// 在UI根下安装真实终端，启用raw/备用屏幕/鼠标/括号粘贴并注册恢复回执
    pub async fn mount(desktop: &DesktopSession) -> Result<Self> {
        let application = desktop.application();
        let state = desktop.state();
        let root = desktop.root_context();
        let service = application
            .install_in::<TerminalAssembly>(&root, TerminalAssemblyInputs { state })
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
            scope,
            client,
            service,
        })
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
    use composition_compat::{InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn generated_terminal_keeps_previous_wire_contract() {
        let previous = Contract {
            interface: InterfaceId {
                namespace: "ui".into(),
                name: "terminal".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([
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
