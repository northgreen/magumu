//! 真实Lua组件注册动作并创建可点击节点；检查实际画面、原节点上下文与权限边界
mod support;
use composition_compat::{Definition, Loader};
use composition_host::Application;
use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction},
};
use ratatui::{Terminal, backend::TestBackend};
use std::{collections::BTreeMap, rc::Rc, time::Duration};
#[tokio::test]
async fn lua_node_click_uses_its_own_action_and_delivers_original_node_identity()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;
}

async fn scenario() {
    // 准备真实Application与Lua动作；不调用外部模型或读取用户配置。
    let app = Application::new();
    let magumu_run_controller::StartedSession {
        client,
        runtime: _runtime,
    } = start_in_application(
        app.clone(),
        magumu_run_controller::AgentSettings::demo(),
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        Tools::in_application(app.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
    let desktop = DesktopSession::mount(&client, Bindings::default())
        .await
        .unwrap();
    let mut loader = Loader::new(app.executor(), app.interfaces());
    loader.backend("lua", composition_lua::LuaJit).unwrap();
    let source = r#"return function(ctx)
            local p=protocol(ctx)
            local desktop=ctx:require('ui.desktop/v3')
            local buffer=desktop:attach('test.node.action','NODE ACTION')
            local surface=buffer:surface()
            local actions=ctx:require('ui.actions/v3')
            local calls=0
            local handler=ctx:object(ctx:describe('ui.action_handler/v2'),{
                invoke=function(args)
                    local request=args[1]
                    calls=calls+1
                    assert(request.action=='example.node'
                        and tostring(request.version)=='1')
                    assert(tostring(request.node.value.node)=='1'
                        and tostring(request.node.value.revision)=='1')
                    assert(request.window~=nil and request.buffer~=nil
                        and request.arguments=='accepted')
                    buffer:update(buffer:revision(),'NODE_CLICK_RESULT')
                    return 'NODE_CLICK_DONE_'..calls
                end,
            })
            p.call(actions,'ui.actions/v3','register',{{
                id='example.node',
                name='节点动作',
                scope='window',
                description='节点动作',
                version=1,parameters={kind='String'},
            },handler})
            local function update(action,version,value)
                local node={
                    id=1,
                    click={id=action,version=version,arguments=value},
                    content={kind='text',runs={{text='CLICK_NODE'}}},
                }
                return p.call(surface,'ui.surface/v2','commit',{{
                    revision=surface:revision(),
                    edits={{op='put',node=node},{op='root',id=1}},
                }})
            end
            assert(not pcall(function()
                update('ui.quit',1,'accepted')
            end),'节点不能借用宿主动作')
            assert(not pcall(function()
                update('example.node',2,'accepted')
            end),'公开版本必须匹配')
            assert(not pcall(function()
                update('example.node',1,123)
            end),'动作参数必须按Schema校验')
            update('example.node',1,'accepted')
            buffer:open(false)
        end"#;
    let component = loader
        .load(Definition {
            name: "node.action".into(),
            backend: "lua".into(),
            source: support::lua(source),
            inject: vec!["ui.desktop/v3".into(), "ui.actions/v3".into()],
            provide: vec![],
        })
        .unwrap();
    let provider = app
        .mount_in(&desktop.owner_context(), component)
        .await
        .unwrap();
    desktop
        .dispatch(InputAction::Prepare {
            width: 120,
            height: 40,
        })
        .await
        .unwrap();
    let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
    terminal.draw(|frame| desktop.draw(frame)).unwrap();
    let cells = terminal.backend().buffer();
    let mut point = None;
    for y in 0..40 {
        for x in 0..110 {
            if "CLICK_NODE".chars().enumerate().all(|(index, c)| {
                cells[(x + index as u16, y)].symbol() == c.to_string()
            }) {
                point = Some((x, y));
            }
        }
    }
    let (x, y) = point.expect("node must be on the actual screen");

    // 在实际已画出的单元格触发点击，并等待异步动作的真实结果。
    click(&desktop, x, y).await;
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let snapshot = desktop.inspect().await.unwrap();
            if snapshot.message == "NODE_CLICK_DONE_1" {
                assert!(
                    snapshot
                        .buffers
                        .iter()
                        .any(|buffer| { buffer.text == "NODE_CLICK_RESULT" })
                );
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    // 原Surface已由纯文本替换；旧位置不能重放原节点动作。
    click(&desktop, x, y).await;
    assert_eq!(
        desktop.inspect().await.unwrap().message,
        "NODE_CLICK_DONE_1",
        "旧画面的命中不能重放已消失的节点动作"
    );
    assert!(client.snapshot().await.unwrap().runs.is_empty());
    app.retire(provider).await.unwrap();
    desktop.close().await.unwrap();
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

async fn click(desktop: &DesktopSession, x: u16, y: u16) {
    desktop
        .dispatch(InputAction::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        }))
        .await
        .unwrap();
}
