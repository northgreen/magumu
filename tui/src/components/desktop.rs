use crate::{Bindings, Ui, framework::*, key_action, workspace::AppBuffer};
use composition_compat::{Contract, Effect, InterfaceId, Method, Object, Shape, Value as Wire};
use composition_host::Scope;
use crossterm::event::{KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use next_agent::{Client, Command, Error, Result, Snapshot};
use ratatui::{Frame, layout::Rect};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

pub const DESKTOP: &str = "ui.desktop/v1";
const INPUT: &str = "ui.input/v1";
fn id(name: &str) -> InterfaceId {
    InterfaceId {
        namespace: "ui".into(),
        name: name.into(),
        major: 1,
    }
}
pub fn desktop_contract() -> Contract {
    Contract {
        interface: id("desktop"),
        types: BTreeMap::new(),
        methods: BTreeMap::from([
            (
                "detach".into(),
                Method {
                    arguments: vec![],
                    output: Shape::Null,
                },
            ),
            (
                "attach".into(),
                Method {
                    arguments: vec![Shape::String, Shape::String],
                    output: Shape::Object(id("buffer")),
                },
            ),
        ]),
    }
}
pub(super) fn input_contract() -> Contract {
    Contract {
        interface: id("input"),
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "dispatch".into(),
            Method {
                arguments: vec![Shape::String],
                output: Shape::String,
            },
        )]),
    }
}
fn buffer_contract() -> Contract {
    Contract {
        interface: id("buffer"),
        types: BTreeMap::new(),
        methods: BTreeMap::from([
            (
                "surface".into(),
                Method {
                    arguments: vec![],
                    output: Shape::Object(InterfaceId {
                        namespace: "ui".into(),
                        name: "surface".into(),
                        major: 1,
                    }),
                },
            ),
            (
                "keymap".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::Null,
                },
            ),
            (
                "text".into(),
                Method {
                    arguments: vec![],
                    output: Shape::String,
                },
            ),
            (
                "edit".into(),
                Method {
                    arguments: vec![
                        Shape::Integer {
                            signed: false,
                            bits: 64,
                        },
                        Shape::String,
                    ],
                    output: Shape::Integer {
                        signed: false,
                        bits: 64,
                    },
                },
            ),
            (
                "window".into(),
                Method {
                    arguments: vec![Shape::Bool],
                    output: Shape::Object(InterfaceId {
                        namespace: "ui".into(),
                        name: "window".into(),
                        major: 1,
                    }),
                },
            ),
            (
                "document".into(),
                Method {
                    arguments: vec![
                        Shape::Integer {
                            signed: false,
                            bits: 64,
                        },
                        Shape::String,
                    ],
                    output: Shape::Integer {
                        signed: false,
                        bits: 64,
                    },
                },
            ),
            (
                "update".into(),
                Method {
                    arguments: vec![
                        Shape::Integer {
                            signed: false,
                            bits: 64,
                        },
                        Shape::String,
                    ],
                    output: Shape::Integer {
                        signed: false,
                        bits: 64,
                    },
                },
            ),
            (
                "revision".into(),
                Method {
                    arguments: vec![],
                    output: Shape::Integer {
                        signed: false,
                        bits: 64,
                    },
                },
            ),
            (
                "open".into(),
                Method {
                    arguments: vec![Shape::Bool],
                    output: Shape::Integer {
                        signed: false,
                        bits: 64,
                    },
                },
            ),
        ]),
    }
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("界面组件调用失败：{error}"))
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::Script(error.to_string())
}
struct Binding {
    buffer: BufferId,
    owner: composition_core::ActivationOwner,
    temporary: Rc<RefCell<Vec<WindowId>>>,
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum InputAction {
    Invoke {
        action: String,
        args: serde_json::Value,
    },
    ConfigureKeymap(crate::keymap::Config),
    Key(KeyEvent),
    Paste(String),
    Mouse(MouseEvent),
    Snapshot(Box<Snapshot>),
    TextDeltas(Vec<next_agent::Event>),
    Prepare {
        width: u16,
        height: u16,
    },
    Notice(String),
    State,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputReply {
    pub command: Option<Command>,
    pub auto_assign: Option<next_agent::Id>,
    pub quitting: bool,
}
/// Desktop唯一可变状态位于原生服务中；终端只持只读绘制视图
#[derive(Clone)]
pub struct DesktopSession {
    changed: tokio::sync::watch::Receiver<u64>,
    state: Rc<RefCell<Ui>>,
    scope: Scope,
    input: Object,
    root: Scope,
}
impl DesktopSession {
    /// 可信宿主装配入口，不在公开Desktop契约中导出主题控制能力
    pub fn appearance(&self) -> Option<super::appearance::Appearance> {
        self.state.borrow().appearance.clone()
    }
    /// 仅供可信原生宿主装配后代，不在跨语言Desktop契约中导出
    pub fn owner_context(&self) -> composition_compat::GuestContext {
        self.root.context()
    }
    pub(crate) fn application(&self) -> next_agent::Application {
        self.root.application()
    }
    pub async fn mount(client: &Client, bindings: Bindings) -> Result<Self> {
        // 首次调用先等待agent装配完成，不能在宿主根尚未创建时提前申请UI作用域
        let snapshot = client.snapshot().await?;
        let application = client.application();
        let (changes, changed) = tokio::sync::watch::channel(0_u64);
        let root = application
            .scope("ui.session", vec![])
            .await
            .map_err(bridge)?;
        let state = Rc::new(RefCell::new(Ui::empty(snapshot)));
        let appearance = super::appearance::install(&application, &root.context(), changes.clone())
            .await
            .map_err(bridge)?;
        super::theme_provider::install_default(&application, &root.context())
            .await
            .map_err(bridge)?;
        appearance
            .refresh_source(&application, &root.context())
            .await
            .map_err(bridge)?;
        state.borrow_mut().appearance = Some(appearance);
        let registry = Rc::new(RefCell::new(BTreeMap::<String, Binding>::new()));
        let desktop_state = state.clone();
        let desktop_registry = registry.clone();
        let desktop_changes = changes.clone();
        let control_application = application.clone();
        let control_root = root.context();
        let _service=application.provide_bundle_in(&root.context(),vec![desktop_contract(),super::control::contract()],vec![],move|owner,executor|{let state=desktop_state.clone();let registry=desktop_registry.clone();let local=executor.clone();let changes=desktop_changes.clone();let application=control_application.clone();let root=control_root.clone();Box::pin(async move{
            let control=super::control::Control{application,root,state:state.clone(),changes:changes.clone()};
            let desktop_owner=owner.core_owner();
            let desktop=Object::export(&executor,owner.clone(),desktop_contract(),move|caller,method,mut args|{let state=state.clone();let registry=registry.clone();let executor=local.clone();let desktop_owner=desktop_owner.clone();let changes=changes.clone();Box::pin(async move{
                if method=="detach"{let mut state=state.borrow_mut();let ids=state.desktop.buffers().filter(|buffer|buffer.content.provider==Some(caller.identity())).map(|buffer|buffer.id).collect::<Vec<_>>();for id in ids{state.desktop.buffer_mut(id).unwrap().content.offline=true;}touch(&changes);return Ok(Effect::read(Wire::Null));}
                let Wire::String(key)=args.remove(0)else{unreachable!()};let Wire::String(title)=args.remove(0)else{unreachable!()};if key.is_empty()||key.len()>128||title.len()>256{return Err(foreign("无效Buffer键或标题"));}
                let previous=registry.borrow().get(&key).map(|binding|binding.owner.clone());if let Some(previous)=previous&&previous.identity()!=caller.identity()&&previous.pin_live().await.is_ok(){return Err(foreign("Buffer仍有活跃内容提供者"));}
                let owner=caller.core_owner();let existing=registry.borrow().get(&key).map(|binding|binding.buffer);if existing.is_none()&&state.borrow().desktop.buffers().any(|buffer|super::content::buffer_key(buffer.content.kind,buffer.content.agent)==key){return Err(foreign("内置Buffer由内容提供者更新，扩展不能接管用户草稿或历史"));}let buffer=existing.unwrap_or_else(||state.borrow_mut().desktop.create_buffer(title.clone(),AppBuffer::extension()));
                if let Some(buffer)=state.borrow_mut().desktop.buffer_mut(buffer){buffer.title=title;buffer.content.keymap_key=Some(key.clone());buffer.content.provider=Some(caller.identity());buffer.content.offline=false;buffer.content.error=None;}
                let temporary=Rc::new(RefCell::new(vec![]));registry.borrow_mut().insert(key.clone(),Binding{buffer,owner:owner.clone(),temporary:temporary.clone()});
                let state_cleanup=state.clone();let registry_cleanup=registry.clone();let cleanup_key=key.clone();let identity=owner.identity();
                let cleanup_changes=changes.clone();let cleanup=executor.endpoint(move|_,_|{let state=state_cleanup.clone();let registry=registry_cleanup.clone();let key=cleanup_key.clone();let temporary=temporary.clone();let changes=cleanup_changes.clone();Box::pin(async move{Ok(Effect::new(Wire::Null,Box::new(move|_|Box::pin(async move{
                    let windows=std::mem::take(&mut *temporary.borrow_mut());let mut state=state.borrow_mut();for window in windows{if state.desktop.window(window).is_some(){state.close_window(window).map_err(foreign)?;}}
                    let remove=state.keymap_directory.borrow().local.get(&key).is_some_and(|(owner,_)|*owner==identity);
                    if remove{state.keymap_directory.borrow_mut().local.remove(&key);state.compile_keymaps();}
                    if registry.borrow().get(&key).is_some_and(|binding|binding.owner.identity()==identity)&&let Some(buffer)=state.desktop.buffer_mut(buffer){buffer.content.offline=true;}touch(&changes);Ok(())
                }))))})})?;caller.invoke(cleanup,Wire::Null).await?;
                let local=executor.clone();let code=desktop_owner.clone();touch(&changes);Object::export_owner(&executor,desktop_owner.clone(),buffer_contract(),move|caller,method,mut args|{let state=state.clone();let registry=registry.clone();let key=key.clone();let owner=owner.clone();let changes=changes.clone();let executor=local.clone();let code=code.clone();Box::pin(async move{
                    let _lease=if caller.is_cleanup()&&caller.identity()==identity{None}else{Some(owner.pin_live().await?)};
                    if registry.borrow().get(&key).is_none_or(|binding|binding.owner.identity()!=identity){return Err(composition_compat::Error::Core(composition_core::Error::StaleActivation));}
                    if method=="window"{if caller.is_cleanup(){return Err(foreign("清理期间不能创建窗口"));}let Wire::Bool(floating)=args.remove(0)else{unreachable!()};let window={let mut state=state.borrow_mut();let tab=state.desktop.active_tab().ok_or_else(||foreign("没有活动Tab"))?;if floating{state.desktop.open_float(tab,buffer,FloatPlacement::default(),true)}else{state.desktop.add_tiled(tab,buffer,true)}.map_err(foreign)?};let temporary=registry.borrow().get(&key).unwrap().temporary.clone();if floating{temporary.borrow_mut().push(window);}let valid_registry=registry.clone();let valid_key=key.clone();let authority=super::authority::Authority{state:state.clone(),code,owner,changes:changes.clone(),valid:Rc::new(move||valid_registry.borrow().get(&valid_key).is_some_and(|binding|binding.owner.identity()==identity))};touch(&changes);return Ok(Effect::read(Wire::Object(super::window::export(&executor,authority,window,buffer,temporary)?)));}
                    if method == "surface" {
                        if caller.is_cleanup() {
                            return Err(foreign("清理期间不能创建Surface"));
                        }
                        let valid_registry = registry.clone();
                        let valid_key = key.clone();
                        let authority = super::authority::Authority {
                            state: state.clone(), code, owner, changes: changes.clone(),
                            valid: Rc::new(move || valid_registry.borrow().get(&valid_key)
                                .is_some_and(|binding| binding.owner.identity() == identity)),
                        };
                        let surface = super::surface::export(&executor, authority, buffer)?;
                        return Ok(Effect::read(Wire::Object(surface)));
                    }
                      let mut state=state.borrow_mut();match method.as_str(){
                         "keymap"=>{let Wire::String(input)=args.remove(0)else{unreachable!()};super::keymap::bind_buffer(&mut state,&key,&input,identity).map_err(foreign)?;touch(&changes);Ok(Effect::read(Wire::Null))},
                        "text"=>{let target=state.desktop.buffer(buffer).ok_or_else(||foreign("Buffer已删除"))?;let text=target.content.text();Ok(Effect::read(Wire::String(text)))},
                        "edit"=>{let Wire::Unsigned(expected)=args.remove(0)else{unreachable!()};let Wire::String(text)=args.remove(0)else{unreachable!()};if text.len()>2_097_152{return Err(foreign("编辑内容超过2MiB"));}let target=state.desktop.buffer_mut(buffer).ok_or_else(||foreign("Buffer已删除"))?;
                            if target.revision!=expected{return Err(composition_compat::Error::RevisionConflict{expected,actual:target.revision});}
                            let revision=state.replace_editor_text(buffer,text).map_err(foreign)?;touch(&changes);Ok(Effect::read(Wire::Unsigned(revision)))},
                        "revision"=>Ok(Effect::read(Wire::Unsigned(state.desktop.buffer(buffer).ok_or_else(||foreign("Buffer已删除"))?.revision))),
                        "update"|"document"=>{let Wire::Unsigned(expected)=args.remove(0)else{unreachable!()};let Wire::String(text)=args.remove(0)else{unreachable!()};if text.len()>8_388_608{return Err(foreign("Buffer内容超过8MiB"));}let document=if method=="document"{serde_json::from_str::<super::document::Document>(&text).map_err(foreign)?}else{if text.len()>2_097_152||text.lines().take(65_537).count()>65_536{return Err(foreign("文本超过2MiB或65536行，请分页"));}super::document::Document::text(&text)};let document=document.native().map_err(foreign)?;let target=state.desktop.buffer_mut(buffer).ok_or_else(||foreign("Buffer已删除"))?;if target.revision!=expected{return Err(foreign(format!("Buffer revision冲突：expected {expected}, actual {}",target.revision)));}target.content.blocks = document.blocks;
 target.content.scene=None;target.content.lines = document.lines;target.content.items=document.items;target.content.pages=document.pages;target.revision=target.revision.checked_add(1).ok_or_else(||foreign("Buffer revision耗尽"))?;let revision=target.revision;touch(&changes);Ok(Effect::read(Wire::Unsigned(revision)))},
                        "open"=>{if caller.is_cleanup(){return Err(foreign("退役清理期间不能创建窗口"));}let Wire::Bool(floating)=args.remove(0)else{unreachable!()};let tab=state.desktop.active_tab().ok_or_else(||foreign("没有活动Tab"))?;let window=if floating{state.desktop.open_float(tab,buffer,FloatPlacement::default(),true)}else{state.desktop.add_tiled(tab,buffer,true)}.map_err(foreign)?;if floating{registry.borrow_mut().get_mut(&key).unwrap().temporary.borrow_mut().push(window);}touch(&changes);Ok(Effect::read(Wire::Unsigned(window.0)))},
                        _=>Err(composition_compat::Error::UnknownMethod(method))
                    }
                })}).map(|object|Effect::read(Wire::Object(object)))
            })})?;let control=control.export(owner,&executor)?;Ok(vec![desktop,control])
        })}).await.map_err(bridge)?;
        super::content::install(&application, &root.context(), state.clone()).await?;
        super::command_registry::install(&application, &root.context(), changes.clone()).await?;
        super::builtin_commands::install(&application, &root.context()).await?;
        super::workspace::install(&application, &root.context()).await?;
        super::editor::install(&application, &root.context(), state.clone()).await?;
        let native_editor = application
            .provider(super::editor::INTERFACE)
            .await
            .map_err(bridge)?;
        state.borrow_mut().native_editor = native_editor;
        super::completion::install(&application, &root.context()).await?;
        super::providers::install(
            &application,
            &root.context(),
            changes.clone(),
            state.clone(),
        )
        .await?;
        state
            .borrow_mut()
            .configure_keymap(bindings.compiled()?.config)?;
        let action_directory = state.borrow().action_directory.clone();
        super::action_registry::install(&application, &root.context(), action_directory).await?;
        let keymap_directory = state.borrow().keymap_directory.clone();
        super::keymap::install(&application, &root.context(), keymap_directory).await?;
        super::tool_presenters::install(
            &application,
            &root.context(),
            state.clone(),
            changes.clone(),
        )
        .await?;
        super::input::install(&application, &root.context(), bindings).await?;

        let scope = application
            .scope_in(
                &root.context(),
                "tui.terminal",
                vec![INPUT.into(), super::control::INTERFACE.into()],
            )
            .await
            .map_err(bridge)?;
        let input = scope.require(INPUT).await.map_err(bridge)?;
        Ok(Self {
            changed,
            state,
            scope,
            input,
            root,
        })
    }
    pub async fn dispatch(&self, action: InputAction) -> Result<InputReply> {
        let input = if matches!(action, InputAction::Snapshot(_)) {
            tokio::task::spawn_blocking(move || serde_json::to_string(&action))
                .await
                .map_err(|error| Error::Protocol(format!("快照编码任务失败：{error}")))??
        } else {
            serde_json::to_string(&action)?
        };
        let Wire::String(output) = self
            .scope
            .call(&self.input, "dispatch", vec![Wire::String(input)])
            .await
            .map_err(bridge)?
        else {
            return Err(Error::Protocol("界面输入组件返回错误类型".into()));
        };
        serde_json::from_str::<Result<InputReply>>(&output).map_err(Error::from)?
    }
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changed.clone()
    }
    pub async fn inspect(&self) -> Result<super::DesktopSnapshot> {
        let desktop = self
            .scope
            .require(super::control::INTERFACE)
            .await
            .map_err(bridge)?;
        let Wire::String(output) = self
            .scope
            .call(&desktop, "snapshot", vec![])
            .await
            .map_err(bridge)?
        else {
            return Err(Error::Protocol("Desktop快照返回错误类型".into()));
        };
        serde_json::from_str(&output).map_err(Error::from)
    }
    pub fn draw(&self, frame: &mut Frame) {
        crate::render::render(frame, &self.state.borrow());
    }
    pub fn running(&self) -> bool {
        self.state
            .borrow()
            .snapshot
            .agents
            .values()
            .any(|agent| agent.current.is_some())
    }
    pub(crate) fn expire_input(&self) -> bool {
        let mut state = self.state.borrow_mut();
        let Ui {
            keymaps,
            input_state,
            ..
        } = &mut *state;
        keymaps.expire(input_state)
    }
    pub fn sequence(&self) -> u64 {
        self.state.borrow().snapshot.sequence
    }
    /// 取出异步动作已完成的业务提交结果；宿主应在subscribe通知后排空
    pub fn take_action_reply(&self) -> Option<InputReply> {
        self.state.borrow_mut().pending_actions.pop_front()
    }
    pub async fn close(self) -> Result<()> {
        self.scope.close().await.map_err(bridge)?;
        self.root.close().await.map_err(bridge)
    }
    pub(crate) fn state(&self) -> Rc<RefCell<Ui>> {
        self.state.clone()
    }
    pub(crate) fn root_context(&self) -> composition_compat::GuestContext {
        self.root.context()
    }
}
pub(super) fn touch(changes: &tokio::sync::watch::Sender<u64>) {
    changes.send_modify(|revision| *revision = revision.saturating_add(1));
}
pub(super) fn dispatch(
    ui: &mut Ui,
    bindings: &Bindings,
    action: InputAction,
) -> Result<InputReply> {
    let mut command = None;
    match action {
        InputAction::Key(key) => command = key_action(ui, bindings.map(key))?,
        InputAction::Paste(text) => {
            let action = match ui.keymaps.input(&ui.active_mode()) {
                crate::keymap::InputBehavior::Text => Some("edit.insert"),
                crate::keymap::InputBehavior::Palette => Some("palette.insert"),
                crate::keymap::InputBehavior::Ignore => None,
            };
            if let Some(action) = action {
                let _ = crate::actions::execute(ui, action, &serde_json::json!({"text":text}))?;
            } else {
                ui.message = "当前Mode不接受文本粘贴".into();
            }
        }
        InputAction::Mouse(event) => match event.kind {
            MouseEventKind::Down(MouseButton::Left) => ui.click(event.column, event.row)?,
            MouseEventKind::ScrollUp => ui.scroll_at(event.column, event.row, -3),
            MouseEventKind::ScrollDown => ui.scroll_at(event.column, event.row, 3),
            _ => {}
        },
        InputAction::Snapshot(snapshot) => ui.update(*snapshot),
        InputAction::TextDeltas(events) => {
            let mut sequence = ui.snapshot.sequence;
            for event in &events {
                if event.sequence <= sequence {
                    continue;
                }
                if event.sequence != sequence.saturating_add(1)
                    || !matches!(&event.kind,next_agent::EventKind::TextDelta{run,..}if ui.snapshot.runs.contains_key(run))
                {
                    return Err(Error::Conflict {
                        expected: sequence.saturating_add(1),
                        actual: event.sequence,
                    });
                }
                sequence = event.sequence;
            }
            let mut affected = std::collections::BTreeSet::new();
            for event in events {
                if event.sequence <= ui.snapshot.sequence {
                    continue;
                }
                if let next_agent::EventKind::TextDelta { run, text } = event.kind {
                    let run = ui.snapshot.runs.get_mut(&run).unwrap();
                    run.text.push_str(&text);
                    affected.insert(run.agent);
                    ui.snapshot.sequence = event.sequence;
                }
            }
            let previous_generation = ui.content_generation;
            ui.content_generation = ui.content_generation.wrapping_add(1);
            for (buffer, (generation, _, _)) in &mut ui.projection_cache {
                if let Some(buffer) = ui.desktop.buffer(*buffer)
                    && *generation == previous_generation
                    && buffer.content.kind != crate::BufferKind::Header
                    && !(buffer.content.kind == crate::BufferKind::Conversation
                        && buffer
                            .content
                            .agent
                            .is_some_and(|agent| affected.contains(&agent)))
                {
                    *generation = ui.content_generation;
                }
            }
        }
        InputAction::Prepare { width, height } => {
            crate::render::prepare(ui, Rect::new(0, 0, width, height))
        }
        InputAction::Notice(message) => ui.message = message,
        InputAction::State => {}
        InputAction::ConfigureKeymap(config) => {
            ui.configure_keymap(config)?;
        }
        InputAction::Invoke { action, args } => {
            match crate::actions::execute(ui, &action, &args)? {
                crate::actions::Outcome::Done(value) => command = value,
                crate::actions::Outcome::Submit(text) => command = ui.command(text)?,
                crate::actions::Outcome::Complete => {}
            }
        }
    }
    let auto_assign = if ui.auto_assign && matches!(command, Some(Command::CreateTask { .. })) {
        ui.agent().map(|agent| agent.id)
    } else {
        None
    };
    Ok(InputReply {
        command,
        auto_assign,
        quitting: ui.quitting,
    })
}
