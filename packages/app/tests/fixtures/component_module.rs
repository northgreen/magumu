//! 固定app运行后独立编译；公开DTO只定义协议，不把实现编入宿主
use composition_compat::{Contract, ExportObject, InterfaceId, Method, Shape};
use composition_native::{
    Wire,
    sdk::{Host, Module, NativeEffect},
    typed::NativeValue,
};
use magumu_run_controller::{ModelEvent, TokenInput};
use magumu_tui::{
    SlashCommand,
    components::{action_registry, command_registry},
    scene,
};
use std::collections::BTreeMap;

fn id(namespace: &str, name: &str, major: u32) -> InterfaceId {
    InterfaceId {
        namespace: namespace.into(),
        name: name.into(),
        major,
    }
}
fn method(arguments: Vec<Shape>, output: Shape) -> Method {
    Method { arguments, output }
}
fn capability(value: Wire) -> Result<u64, String> {
    match value {
        Wire::Host(capability) => Ok(capability.id),
        _ => Err("host capability required".into()),
    }
}
async fn update(host: &Host, buffer: u64, text: &str) -> Result<(), String> {
    let revision = host.call(buffer, "revision", vec![]).await?;
    host.call(buffer, "update", vec![revision, Wire::String(text.into())])
        .await?;
    Ok(())
}
fn action(id: &str, parameters: Shape) -> action_registry::Descriptor {
    action_registry::Descriptor {
        id: id.into(),
        description: "原生局部动作".into(),
        version: 1,
        parameters,
        types: BTreeMap::new(),
    }
}
async fn activate_scene(
    host: Host,
    mut args: Vec<Wire>,
) -> Result<NativeEffect, String> {
    let desktop = capability(args.remove(0))?;
    let actions = capability(args.remove(0))?;
    let highlights = capability(args.remove(0))?;
    let declaration = scene::highlight::Declaration {
        name: "ui.title".into(),
        purpose: "原生节点标题".into(),
    };
    host.call(highlights, "declare", vec![vec![declaration].into_wire()?])
        .await?;
    let buffer = capability(
        host.call(
            desktop,
            "attach",
            vec![
                Wire::String("late.native.scene".into()),
                Wire::String("NativeSceneWindow".into()),
            ],
        )
        .await?,
    )?;
    let handler =
        host.object(action_registry::handler_contract(), |_, _, mut args| {
            Box::pin(async move {
                let _invocation =
                    action_registry::Invocation::from_wire(args.remove(0))?;
                Ok(NativeEffect::read(Wire::String("NativeNodeClicked".into())))
            })
        })?;
    host.call(
        actions,
        "register",
        vec![
            action("late.scene.click", Shape::String).into_wire()?,
            handler,
        ],
    )
    .await?;
    let surface = capability(host.call(buffer, "surface", vec![]).await?)?;
    let batch = scene::Batch {
        revision: 0,
        edits: vec![
            scene::Edit::Put {
                node: scene::Node {
                    id: 1,
                    highlight: Some("ui.title".into()),
                    click: Some(scene::Action {
                        id: "late.scene.click".into(),
                        version: 1,
                        arguments: serde_json::Value::String("inspect".into()),
                    }),
                    geometry: scene::Geometry::default(),
                    content: scene::Content::Text {
                        runs: vec![scene::Run {
                            text: "NATIVE_SCENE_VERSION".into(),
                            highlight: None,
                            groups: vec![],
                        }],
                        overflow: scene::Overflow::Wrap,
                    },
                },
            },
            scene::Edit::Root { id: 1 },
        ],
    };
    host.call(surface, "commit", vec![batch.into_wire()?])
        .await?;
    host.call(buffer, "open", vec![Wire::Bool(false)]).await?;
    Ok(NativeEffect::read(Wire::Null))
}
async fn activate_panel(
    host: Host,
    name: String,
    mut args: Vec<Wire>,
) -> Result<NativeEffect, String> {
    let keys = name == "activate_keys";
    let desktop = capability(args.remove(0))?;
    let registry = capability(args.remove(0))?;
    let buffer = capability(
        host.call(
            desktop,
            "attach",
            vec![
                Wire::String("late.native.panel".into()),
                Wire::String("LateNativePanel".into()),
            ],
        )
        .await?,
    )?;
    update(&host, buffer, "NATIVE_PANEL_VERSION").await?;
    let contract = if keys {
        action_registry::handler_contract()
    } else {
        command_registry::handler_contract()
    };
    let handler = host.object(contract, move |host, _, mut args| {
        Box::pin(async move {
            if keys {
                let _invocation =
                    action_registry::Invocation::from_wire(args.remove(0))?;
            } else {
                let _invocation =
                    command_registry::Invocation::from_wire(args.remove(0))?;
            }
            update(&host, buffer, "NATIVE_COMMAND_VERSION").await?;
            let reply = if keys {
                Wire::String("NativeCommandComplete".into())
            } else {
                Ok::<_, magumu_run_controller::Error>(
                    command_registry::Execution::Notice(
                        "NativeCommandComplete".into(),
                    ),
                )
                .into_wire()?
            };
            Ok(NativeEffect::read(reply))
        })
    })?;
    if keys {
        host.call(
            registry,
            "register",
            vec![
                action("late.native.probe", Shape::Null).into_wire()?,
                handler,
            ],
        )
        .await?;
        let mut config = magumu_tui::keymap::Config::default();
        config.buffers.push(magumu_tui::keymap::BufferRule {
            minor_modes: vec![],
            buffer: "late.native.panel".into(),
            mode: None,
            bindings: vec![magumu_tui::keymap::Binding::action(
                &["F2"],
                "late.native.probe",
            )],
        });
        host.call(buffer, "keymap", vec![config.into_wire()?])
            .await?;
        let window = capability(
            host.call(buffer, "window", vec![Wire::Bool(false)]).await?,
        )?;
        host.call(window, "focus", vec![]).await?;
    } else {
        let spec = SlashCommand {
            syntax: Default::default(),
            name: "/native-probe".into(),
            usage: "".into(),
            description: "动态原生命令".into(),
            shortcut: None,
            generation: 0,
        };
        host.call(
            registry,
            "register",
            vec![spec.into_wire()?, handler.clone()],
        )
        .await?;
        register_argument(&host, registry, handler).await?;
        host.call(buffer, "open", vec![Wire::Bool(false)]).await?;
    }
    Ok(NativeEffect::read(Wire::Null))
}
async fn register_argument(
    host: &Host,
    registry: u64,
    handler: Wire,
) -> Result<(), String> {
    use magumu_tui::command_syntax::{
        ArgumentKind, ArgumentSpec, CommandSyntax, Entity,
    };
    let syntax = CommandSyntax::sequence(vec![ArgumentSpec::required(
        "原生值",
        ArgumentKind::Entity(Entity::Custom("late-native".into())),
    )]);
    let spec = SlashCommand {
        name: "/native-argument".into(),
        usage: syntax.usage(),
        syntax,
        description: "晚编译原生参数候选".into(),
        shortcut: None,
        generation: 0,
    };
    let completer = host.object(
        command_registry::ArgumentCompleter::contract(),
        |_, _, mut args| {
            Box::pin(async move {
                let input =
                    command_registry::CompleteInput::from_wire(args.remove(0))?;
                let values = vec![command_registry::CompleteValue {
                    revision: 1,
                    value: "native value".into(),
                    label: "原生值".into(),
                    description: format!("晚编译 · {}", input.parameter),
                }];
                Ok(NativeEffect::read(
                    Ok::<_, magumu_run_controller::Error>(values).into_wire()?,
                ))
            })
        },
    )?;
    host.call(
        registry,
        "register_completed",
        vec![spec.into_wire()?, handler, completer],
    )
    .await?;
    Ok(())
}
fn module() -> Module {
    let model = std::env::var("FIXTURE_KIND").unwrap_or_default() == "model";
    let descriptor = if model {
        magumu_run_controller::components::model::contract("demo")
    } else {
        Contract {
            interface: id("late", "panel", 1),
            types: BTreeMap::new(),
            methods: BTreeMap::from([
                (
                    "activate".into(),
                    method(
                        vec![
                            Shape::Object(id("ui", "desktop", 3)),
                            Shape::Object(id("ui", "commands", 3)),
                        ],
                        Shape::Null,
                    ),
                ),
                (
                    "activate_keys".into(),
                    method(
                        vec![
                            Shape::Object(id("ui", "desktop", 3)),
                            Shape::Object(id("ui", "actions", 2)),
                        ],
                        Shape::Null,
                    ),
                ),
                (
                    "activate_scene".into(),
                    method(
                        vec![
                            Shape::Object(id("ui", "desktop", 3)),
                            Shape::Object(id("ui", "actions", 2)),
                            Shape::Object(id("ui", "highlights", 2)),
                        ],
                        Shape::Null,
                    ),
                ),
            ]),
        }
    };
    Module::new(descriptor, |host, name, mut args| {
        Box::pin(async move {
            match name.as_str() {
                "activate_scene" => activate_scene(host, args).await,
                "activate" | "activate_keys" => {
                    activate_panel(host, name, args).await
                }
                "tokens" => {
                    let input = TokenInput::from_wire(args.remove(0))?;
                    let size = match input {
                        TokenInput::Text(text) => text.len(),
                        _ => 1024,
                    };
                    Ok(NativeEffect::read(Wire::Unsigned(size as u64)))
                }
                "generate" => {
                    let _request =
                        magumu_run_controller::ModelRequest::from_wire(
                            args.remove(0),
                        )?;
                    let observer = capability(args.remove(0))?;
                    for event in [
                        ModelEvent::Text("NATIVE_MODEL_VERSION".into()),
                        ModelEvent::Finished,
                    ] {
                        let reply = host
                            .call(observer, "push", vec![event.into_wire()?])
                            .await?;
                        Result::<(), magumu_run_controller::Error>::from_wire(
                            reply,
                        )?
                        .map_err(|error| error.to_string())?;
                    }
                    Ok(NativeEffect::read(
                        Ok::<(), magumu_run_controller::Error>(())
                            .into_wire()?,
                    ))
                }
                _ => Err("unknown method".into()),
            }
        })
    })
}
composition_native::export_module!(module);
