//! 唯一拥有终端后端的组件；扩展只提供数据，不拿Frame或stdout
use super::desktop::DesktopSession;
use composition_compat::{Contract, Effect, InterfaceId, Method, Object, Shape, Value as Wire};
use crossterm::{
    event::{EnableBracketedPaste, EnableMouseCapture},
    execute,
    terminal::{EnterAlternateScreen, enable_raw_mode},
};
use next_agent::{Error, Result};
use ratatui::{Terminal, backend::CrosstermBackend};
use std::{cell::RefCell, collections::BTreeMap, io::stdout, rc::Rc};
const INTERFACE: &str = "ui.terminal/v1";
fn contract() -> Contract {
    Contract {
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
    }
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("终端组件调用失败：{error}"))
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::Script(error.to_string())
}
pub struct TerminalClient {
    scope: composition_host::Scope,
    object: Object,
    service: composition_host::Service,
}
impl TerminalClient {
    pub async fn mount(desktop: &DesktopSession) -> Result<Self> {
        let application = desktop.application();
        let state = desktop.state();
        let root = desktop.root_context();
        let service = application
            .provide_in(
                &root,
                contract(),
                vec![super::desktop::DESKTOP.into()],
                move |owner, executor| {
                    let state = state.clone();
                    Box::pin(async move {
                        enable_raw_mode().map_err(foreign)?;
                        let guard = crate::Guard;
                        execute!(
                            stdout(),
                            EnterAlternateScreen,
                            EnableBracketedPaste,
                            EnableMouseCapture
                        )
                        .map_err(foreign)?;
                        let terminal =
                            Terminal::new(CrosstermBackend::new(stdout())).map_err(foreign)?;
                        let terminal = Rc::new(RefCell::new(Some((terminal, guard))));
                        let release = terminal.clone();
                        let cleanup = executor.endpoint(move |_, _| {
                            let release = release.clone();
                            Box::pin(async move {
                                Ok(Effect::new(
                                    Wire::Null,
                                    Box::new(move |_| {
                                        Box::pin(async move {
                                            release.borrow_mut().take();
                                            Ok(())
                                        })
                                    }),
                                ))
                            })
                        })?;
                        owner.invoke(cleanup, Wire::Null).await?;
                        Object::export(&executor, owner, contract(), move |_, method, _| {
                            let terminal = terminal.clone();
                            let state = state.clone();
                            Box::pin(async move {
                                let mut slot = terminal.borrow_mut();
                                let (terminal, _) =
                                    slot.as_mut().ok_or(composition_compat::Error::Closed)?;
                                match method.as_str() {
                                    "size" => {
                                        terminal.autoresize().map_err(foreign)?;
                                        let area = terminal.get_frame().area();
                                        Ok(Effect::read(Wire::List(vec![
                                            Wire::Unsigned(area.width as u64),
                                            Wire::Unsigned(area.height as u64),
                                        ])))
                                    }
                                    "draw" => {
                                        terminal
                                            .draw(|frame| {
                                                crate::render::render(frame, &state.borrow())
                                            })
                                            .map_err(foreign)?;
                                        Ok(Effect::read(Wire::Null))
                                    }
                                    _ => Err(composition_compat::Error::UnknownMethod(method)),
                                }
                            })
                        })
                    })
                },
            )
            .await
            .map_err(bridge)?;
        let scope = application
            .scope_in(&root, "terminal.client", vec![INTERFACE.into()])
            .await
            .map_err(bridge)?;
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        Ok(Self {
            scope,
            object,
            service,
        })
    }
    pub async fn size(&self) -> Result<(u16, u16)> {
        let Wire::List(values) = self
            .scope
            .call(&self.object, "size", vec![])
            .await
            .map_err(bridge)?
        else {
            return Err(Error::Protocol("终端尺寸返回错误类型".into()));
        };
        match values.as_slice() {
            [Wire::Unsigned(width), Wire::Unsigned(height)] => Ok((*width as u16, *height as u16)),
            _ => Err(Error::Protocol("终端尺寸返回错误参数".into())),
        }
    }
    pub async fn draw(&self) -> Result<()> {
        self.scope
            .call(&self.object, "draw", vec![])
            .await
            .map_err(bridge)?;
        Ok(())
    }
    pub async fn close(self) -> Result<()> {
        self.scope.close().await.map_err(bridge)?;
        self.service.retire().await.map_err(bridge)
    }
}
