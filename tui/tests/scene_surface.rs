//! 走真实Buffer/Surface对象更新并检查实际终端单元格，不能只验证纯布局器
use composition_compat::{ComponentValue, Value};
use composition_host::Application;
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::scene::highlight::{Assignment, Declaration, Theme};
use magumu_tui::scene::{
    Batch, Content, Edit, Geometry, Node, Overflow, Run, Size,
};
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction, appearance},
};
use ratatui::{Terminal, backend::TestBackend, style::Color};
use serde_json::json;
use std::{collections::BTreeMap, rc::Rc};

#[track_caller]
fn locate(cells: &ratatui::buffer::Buffer, label: &str) -> (u16, u16) {
    for y in cells.area.y..cells.area.bottom() {
        for x in cells.area.x..cells.area.right() {
            if label.chars().enumerate().all(|(index, ch)| {
                x + (index as u16) < cells.area.right()
                    && cells[(x + index as u16, y)].symbol() == ch.to_string()
            }) {
                return (x, y);
            }
        }
    }
    let rows = cells
        .content
        .chunks(cells.area.width as usize)
        .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
        .collect::<Vec<_>>();
    panic!("label not visible: {label}\n{}", rows.join("\n"))
}

#[tokio::test]
async fn wheel_and_keyboard_scroll_only_the_hit_region_and_split_views_are_independent()
 {
    use crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind,
    };
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            let magumu_run_controller::StartedSession {
                client,
                runtime: _runtime,
            } = start_in_application(
                app.clone(),
                magumu_run_controller::AgentSettings::demo(),
                BTreeMap::from([(
                    "demo".into(),
                    Rc::new(DemoModel) as Rc<dyn Model>,
                )]),
                Tools::in_application(app.clone()),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap();
            let desktop = DesktopSession::mount(&client, Bindings::default())
                .await
                .unwrap();
            let owner = app
                .scope_root("scroll.content", vec!["ui.desktop/v3".into()])
                .await
                .unwrap();
            let service = owner.require("ui.desktop/v3").await.unwrap();
            let buffer = object(
                &owner,
                &service,
                "attach",
                vec![
                    Value::String("scroll.scene".into()),
                    Value::String("SCROLL SCENE".into()),
                ],
            )
            .await;
            let surface = object(&owner, &buffer, "surface", vec![]).await;
            let text = |prefix: &str| {
                (0..10)
                    .map(|i| format!("{prefix}_{i:02}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let mut left = node(2, Content::Scroll { child: 4 });
            let mut right = node(3, Content::Scroll { child: 5 });
            for node in [&mut left, &mut right] {
                node.geometry.width = Size::Flex { weight: 1 };
                node.geometry.height = Size::Cells { value: 4 };
            }
            let edits = Batch {
                revision: 0,
                edits: vec![
                    Edit::Put {
                        node: node(
                            1,
                            Content::Row {
                                children: vec![2, 3],
                                gap: 1,
                            },
                        ),
                    },
                    Edit::Put { node: left },
                    Edit::Put { node: right },
                    Edit::Put {
                        node: node(4, text_content(text("LEFT"))),
                    },
                    Edit::Put {
                        node: node(5, text_content(text("RIGHT"))),
                    },
                    Edit::Root { id: 1 },
                ],
            };
            owner
                .call(&surface, "commit", vec![edits.into_value().unwrap()])
                .await
                .unwrap();
            owner
                .call(&buffer, "open", vec![Value::Bool(false)])
                .await
                .unwrap();
            let cells = prepare(&desktop).await;
            let (x, y) = locate(&cells, "RIGHT_00");
            desktop
                .dispatch(InputAction::Mouse(MouseEvent {
                    kind: MouseEventKind::ScrollDown,
                    column: x,
                    row: y,
                    modifiers: KeyModifiers::NONE,
                }))
                .await
                .unwrap();
            let cells = prepare(&desktop).await;
            locate(&cells, "LEFT_00");
            let now = std::time::Instant::now();
            for frame in 1..40 {
                desktop.advance_scroll(
                    now + std::time::Duration::from_millis(frame * 33),
                );
                prepare(&desktop).await;
            }
            let cells = prepare(&desktop).await;
            locate(&cells, "RIGHT_03");
            // 滚轮立即移动各自区域；右侧单行操作不改变左侧位置。
            let left_point = locate(&cells, "LEFT_00");
            let right_point = locate(&cells, "RIGHT_03");
            wheel_at(&desktop, left_point, MouseEventKind::ScrollDown).await;
            wheel_at(&desktop, right_point, MouseEventKind::ScrollDown).await;
            wheel_at(
                &desktop,
                right_point,
                MouseEventKind::Down(crossterm::event::MouseButton::Left),
            )
            .await;
            desktop
                .dispatch(InputAction::Invoke {
                    action: "ui.scroll".into(),
                    args: json!({"lines":-3}),
                })
                .await
                .unwrap();
            let cells = prepare(&desktop).await;
            locate(&cells, "LEFT_03");
            locate(&cells, "RIGHT_03");
            settle_scene(&desktop).await;
            let cells = prepare(&desktop).await;
            let left_point = locate(&cells, "LEFT_03");
            locate(&cells, "RIGHT_03");
            wheel_at(&desktop, left_point, MouseEventKind::ScrollUp).await;
            settle_scene(&desktop).await;
            let cells = prepare(&desktop).await;
            locate(&cells, "LEFT_00");
            let right_point = locate(&cells, "RIGHT_03");
            wheel_at(
                &desktop,
                right_point,
                MouseEventKind::Down(crossterm::event::MouseButton::Left),
            )
            .await;
            desktop
                .dispatch(InputAction::Invoke {
                    action: "ui.scroll".into(),
                    args: json!({"lines":1}),
                })
                .await
                .unwrap();
            let cells = prepare(&desktop).await;
            locate(&cells, "RIGHT_04");
            let (x, y) = locate(&cells, "LEFT_00");
            desktop
                .dispatch(InputAction::Mouse(MouseEvent {
                    kind: MouseEventKind::Down(
                        crossterm::event::MouseButton::Left,
                    ),
                    column: x,
                    row: y,
                    modifiers: KeyModifiers::NONE,
                }))
                .await
                .unwrap();
            desktop
                .dispatch(InputAction::Invoke {
                    action: "ui.scroll".into(),
                    args: json!({"lines":i32::MAX}),
                })
                .await
                .unwrap();
            let cells = prepare(&desktop).await;
            locate(&cells, "LEFT_06");
            locate(&cells, "RIGHT_04");
            desktop
                .dispatch(InputAction::Key(KeyEvent::new(
                    KeyCode::Char('w'),
                    KeyModifiers::CONTROL,
                )))
                .await
                .unwrap();
            desktop
                .dispatch(InputAction::Key(KeyCode::Char('v').into()))
                .await
                .unwrap();
            let cells = prepare(&desktop).await;
            locate(&cells, "LEFT_00");
            locate(&cells, "LEFT_06");
            owner.close().await.unwrap();
            desktop.close().await.unwrap();
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await
}
async fn wheel_at(
    desktop: &DesktopSession,
    point: (u16, u16),
    kind: crossterm::event::MouseEventKind,
) {
    desktop
        .dispatch(InputAction::Mouse(crossterm::event::MouseEvent {
            kind,
            column: point.0,
            row: point.1,
            modifiers: crossterm::event::KeyModifiers::NONE,
        }))
        .await
        .unwrap();
}
async fn settle_scene(desktop: &DesktopSession) {
    let now = std::time::Instant::now();
    for frame in 1..40 {
        desktop
            .advance_scroll(now + std::time::Duration::from_millis(frame * 33));
        prepare(desktop).await;
    }
}
fn batch(revision: u64, label: &str) -> Value {
    let mut left = node(1, text_content(label.into()));
    left.highlight = Some("sample.title".into());
    left.geometry.width = Size::Flex { weight: 1 };
    let mut right = node(2, text_content("中文右侧".into()));
    right.geometry.width = Size::Flex { weight: 1 };
    Batch {
        revision,
        edits: vec![
            Edit::Put { node: left },
            Edit::Put { node: right },
            Edit::Put {
                node: node(
                    3,
                    Content::Row {
                        children: vec![1, 2],
                        gap: 2,
                    },
                ),
            },
            Edit::Root { id: 3 },
        ],
    }
    .into_value()
    .unwrap()
}
fn node(id: u64, content: Content) -> Node {
    Node {
        id,
        click: None,
        highlight: None,
        geometry: Geometry::default(),
        content,
    }
}
fn text_content(text: String) -> Content {
    Content::Text {
        runs: vec![Run {
            text,
            highlight: None,
            groups: vec![],
        }],
        overflow: Overflow::Wrap,
    }
}
async fn object(
    scope: &composition_host::Scope,
    parent: &composition_compat::Object,
    method: &str,
    args: Vec<Value>,
) -> composition_compat::Object {
    let Value::Object(object) = scope.call(parent, method, args).await.unwrap()
    else {
        panic!("object required")
    };
    object
}
async fn prepare(desktop: &DesktopSession) -> ratatui::buffer::Buffer {
    desktop
        .dispatch(InputAction::Prepare {
            width: 120,
            height: 40,
        })
        .await
        .unwrap();
    let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
    terminal.draw(|frame| desktop.draw(frame)).unwrap();
    terminal.backend().buffer().clone()
}
#[tokio::test]
async fn live_surface_renders_layout_and_colors_come_only_from_separate_theme_capability()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            let magumu_run_controller::StartedSession {
                client,
                runtime: _runtime,
            } = start_in_application(
                app.clone(),
                magumu_run_controller::AgentSettings::demo(),
                BTreeMap::from([(
                    "demo".into(),
                    Rc::new(DemoModel) as Rc<dyn Model>,
                )]),
                Tools::in_application(app.clone()),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap();
            let desktop = DesktopSession::mount(&client, Bindings::default())
                .await
                .unwrap();
            let owner = app
                .scope_root(
                    "scene.content",
                    vec!["ui.desktop/v3".into(), appearance::HIGHLIGHTS.into()],
                )
                .await
                .unwrap();
            let directory =
                owner.require(appearance::HIGHLIGHTS).await.unwrap();
            let service = owner.require("ui.desktop/v3").await.unwrap();
            let buffer = object(
                &owner,
                &service,
                "attach",
                vec![
                    Value::String("sample.scene".into()),
                    Value::String("SCENE PANEL".into()),
                ],
            )
            .await;
            let surface = object(&owner, &buffer, "surface", vec![]).await;
            assert!(
                owner
                    .call(&surface, "commit", vec![batch(0, "HELLO NODE")])
                    .await
                    .is_err(),
                "必须先声明高亮组"
            );
            owner
                .call(
                    &directory,
                    "declare",
                    vec![
                        vec![Declaration {
                            name: "sample.title".into(),
                            purpose: "节点标题".into(),
                        }]
                        .into_value()
                        .unwrap(),
                    ],
                )
                .await
                .unwrap();
            owner
                .call(&surface, "commit", vec![batch(0, "HELLO NODE")])
                .await
                .unwrap();
            owner
                .call(&buffer, "open", vec![Value::Bool(false)])
                .await
                .unwrap();
            let initial = prepare(&desktop).await;
            let text = initial
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>();
            assert!(text.contains("HELLO NODE"), "{text}");
            assert!(owner.require(appearance::CONTROL).await.is_err());
            let painter = app
                .scope_root(
                    "independent.theme",
                    vec![appearance::CONTROL.into()],
                )
                .await
                .unwrap();
            let control = painter.require(appearance::CONTROL).await.unwrap();
            let base = desktop.appearance().unwrap().theme().revision;
            for (revision, color, expected) in
                [(base, "red", Color::Red), (base + 1, "green", Color::Green)]
            {
                let theme = Theme {
                    palette: BTreeMap::new(),
                    groups: BTreeMap::from([(
                        "sample.title".into(),
                        Assignment::Style {
                            foreground: Some(color.into()),
                            background: None,
                            add: vec![],
                            remove: vec![],
                        },
                    )]),
                };
                painter
                    .call(
                        &control,
                        "replace",
                        vec![
                            Value::Unsigned(revision),
                            theme.into_value().unwrap(),
                        ],
                    )
                    .await
                    .unwrap();
                let cells = prepare(&desktop).await;
                assert!(
                    cells
                        .content()
                        .iter()
                        .any(|cell| cell.symbol() == "H" && cell.fg == expected)
                );
                let Value::Unsigned(tree_revision) =
                    owner.call(&surface, "revision", vec![]).await.unwrap()
                else {
                    panic!("revision required")
                };
                assert_eq!(tree_revision, 1, "换主题不能更新显示树");
            }
            assert!(
                owner
                    .call(&surface, "commit", vec![batch(0, "STALE")])
                    .await
                    .is_err()
            );
            let Value::String(original) =
                owner.call(&buffer, "text", vec![]).await.unwrap()
            else {
                panic!("text required")
            };
            assert!(
                original.contains("HELLO NODE") && !original.contains("STALE")
            );
            let mut oversized = node(1, text_content("x".repeat(131073)));
            oversized.highlight = Some("sample.title".into());
            oversized.geometry.width = Size::Cells { value: 1 };
            let invalid_layout = Batch {
                revision: 1,
                edits: vec![Edit::Put { node: oversized }],
            };
            owner
                .call(
                    &surface,
                    "commit",
                    vec![invalid_layout.into_value().unwrap()],
                )
                .await
                .unwrap();
            let old = prepare(&desktop)
                .await
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>();
            assert!(
                old.contains("HELLO NODE"),
                "排版失败应保留旧画面，不能终止UI：{old}"
            );
            owner
                .call(&surface, "commit", vec![batch(2, "RECOVERED NODE")])
                .await
                .unwrap();
            assert!(
                prepare(&desktop)
                    .await
                    .content()
                    .iter()
                    .map(|cell| cell.symbol())
                    .collect::<String>()
                    .contains("RECOVERED NODE")
            );
            owner.close().await.unwrap();
            let other = app.scope_root("other", vec![]).await.unwrap();
            assert!(
                other
                    .call(&surface, "commit", vec![batch(1, "LATE")])
                    .await
                    .is_err(),
                "旧Surface拒绝退役后的更新"
            );
            other.close().await.unwrap();
            assert!(
                prepare(&desktop)
                    .await
                    .content()
                    .iter()
                    .map(|cell| cell.symbol())
                    .collect::<String>()
                    .contains("RECOVERED NODE"),
                "内容组件退役仍保留最后画面"
            );
            painter.close().await.unwrap();
            desktop.close().await.unwrap();
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await
}
