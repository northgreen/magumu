//! 类型化公开客户端的实际调用；固定字段、业务错误与桥接拒绝分别验收。
use composition_compat::{ComponentValue, ExportObject, Shape, Value};
use magumu_run_controller::*;
use std::{collections::BTreeMap, rc::Rc};

#[test]
fn mail_delivery_and_waiting_survive_the_typed_snapshot_wire() {
    let mut snapshot = Snapshot::default();
    for (index, delivery) in [
        MailDelivery::Historical,
        MailDelivery::Pending,
        MailDelivery::Queued { execution: 12 },
        MailDelivery::Delivered {
            run: 14,
            request_index: Some(2),
        },
    ]
    .into_iter()
    .enumerate()
    {
        snapshot.mail.push(Mail {
            id: index as Id + 1,
            from: 7,
            to: 9,
            task: Some(11),
            reply_to: (index > 0).then_some(1),
            text: "agent-data".into(),
            delivery,
        });
    }
    snapshot
        .scheduling
        .insert(12, SchedulingWait::Workspace { agent: 7 });
    snapshot.task_metadata.insert(
        12,
        TaskMetadata {
            delegated_from: Some(14),
            ..Default::default()
        },
    );
    let restored =
        Snapshot::from_value(snapshot.clone().into_value().unwrap()).unwrap();
    assert_eq!(restored.scheduling, snapshot.scheduling);
    for (actual, expected) in restored.mail.iter().zip(&snapshot.mail) {
        assert_eq!(actual.delivery, expected.delivery);
        assert_eq!(actual.reply_to, expected.reply_to);
    }
    assert_eq!(restored.task_metadata[&12].delegated_from, Some(14));
    let mut types = BTreeMap::new();
    assert_eq!(Mail::shape(&mut types), Shape::Ref("agent.mail/v3".into()));
    let Shape::Record(mail) = &types["agent.mail/v3"] else {
        panic!("mail record")
    };
    assert_eq!(
        mail["delivery"],
        Shape::Ref("agent.mail_delivery/v2".into())
    );
}

#[test]
fn request_audit_shares_frozen_tools_and_preserves_full_wire_and_journal() {
    let record = RequestRecord {
        thinking: None,
        parent_request: None,
        failure: None,
        selection: Default::default(),
        context_usage: None,
        usage: None,
        instructions: None,
        finish: None,
        model: "local/test".into(),
        system_prompt: "冻结规则".into(),
        tools: vec![ToolSpec {
            default_policy: None,
            name: "test.frozen".into(),
            description: "冻结工具".into(),
            input: serde_json::json!({"type": "object"}),
            output: serde_json::json!({"type": "string"}),
            generation: 17,
            permission: Permission::Read,
            parallel: true,
        }]
        .into(),
        context_revision: 3,
        runtime_context: "真实运行环境".into(),
    };
    let mut copy = record.clone();
    assert!(std::sync::Arc::ptr_eq(&record.tools, &copy.tools));
    let json = serde_json::to_value(&record).unwrap();
    assert!(json["tools"].is_array());
    let wire = record.clone().into_value().unwrap();
    let restored = RequestRecord::from_value(wire).unwrap();
    assert_eq!(serde_json::to_value(restored).unwrap(), json);
    let restored: RequestRecord = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(serde_json::to_value(restored).unwrap(), json);
    // 显式修改使用写时复制，既有审计事实保持原Schema与代次。
    std::sync::Arc::make_mut(&mut copy.tools)[0].input =
        serde_json::json!({"type": "null"});
    assert_eq!(record.tools[0].input["type"], "object");
    assert_eq!(record.tools[0].generation, 17);
}

#[test]
fn changed_contracts_publish_explicit_versions_and_named_fields() {
    let contracts = [
        (components::model::contract("protocol"), 6),
        (components::model::ModelObserver::contract(), 4),
        (
            components::tool::contract(&ToolSpec {
                default_policy: None,
                name: "test.protocol".into(),
                description: "协议验证".into(),
                input: serde_json::json!({"type": "object"}),
                output: serde_json::json!({"type": "object"}),
                generation: 17,
                permission: Permission::Read,
                parallel: true,
            }),
            4,
        ),
        (components::tool::observer_contract(), 2),
        (
            components::adapter::contract("openai-chat-completions", 7),
            7,
        ),
        (components::adapter::client_contract(), 6),
        (components::catalog::contract(), 2),
        (components::context::contract(), 7),
        (components::coordinator::contract(), 7),
        (components::journal::contract(), 3),
        (components::policy::contract(), 3),
        (components::workspace::contract(), 3),
    ];
    for (contract, expected) in contracts {
        assert_eq!(
            contract.interface.major,
            expected,
            "{}",
            contract.interface.key()
        );
        contract.validate().unwrap();
    }
    let adapter = components::adapter::contract("openai-chat-completions", 7);
    assert_eq!(adapter.interface.major, 7);
    adapter.validate().unwrap();
    let model = components::model::contract("protocol");
    assert_eq!(
        model.methods["generate"].arguments[0],
        Shape::Ref("agent.model_request/v3".into())
    );
    assert_eq!(
        model.methods["tokens"].arguments[0],
        Shape::Ref("agent.token_input/v2".into())
    );
    let Shape::Record(fields) = &model.types["agent.tool_call/v1"] else {
        panic!("固定字段")
    };
    assert_eq!(fields["arguments"], Shape::Dynamic);
    let observer = components::model::ModelObserver::contract();
    let Shape::Variant(events) = &observer.types["agent.model_event/v3"] else {
        panic!("固定事件")
    };
    let Shape::Record(text) = &events["Text"] else {
        panic!("命名文本载荷")
    };
    assert_eq!(text, &BTreeMap::from([("text".into(), Shape::String)]));
}

#[test]
fn capability_dtos_reject_previous_wire_identity_and_expose_no_approval_to_plugins()
 {
    let mut task_types = BTreeMap::new();
    assert_eq!(
        Task::shape(&mut task_types),
        Shape::Ref("agent.task/v3".into())
    );
    let Shape::Record(task_fields) = &task_types["agent.task/v3"] else {
        panic!("task record")
    };
    assert_eq!(
        task_fields["execution"],
        Shape::Ref("agent.execution/v1".into()),
    );
    let Shape::Record(execution_fields) = &task_types["agent.execution/v1"]
    else {
        panic!("公共执行事实必须由命名记录描述")
    };
    assert!(execution_fields.contains_key("handoff_ceilings"));
    for field in ["budget", "usage", "completion"] {
        assert!(task_fields.contains_key(field), "{field}");
    }
    let mut role = AgentSettings::demo().roles[0].clone().into_value().unwrap();
    let Value::Record { type_name, fields } = &mut role else {
        panic!("role record")
    };
    assert_eq!(type_name, "agent.role/v4");
    assert!(fields.contains_key("capabilities"));
    assert!(fields.contains_key("permissions"));
    *type_name = "agent.role/v2".into();
    assert!(Role::from_value(role).is_err());

    let command = Command::ApproveCapability {
        name: "mcp.local".into(),
        revision: 17,
    };
    let mut command = command.into_value().unwrap();
    let Value::Variant { type_name, .. } = &mut command else {
        panic!("command variant")
    };
    assert_eq!(type_name, "agent.command/v13");
    *type_name = "agent.command/v4".into();
    assert!(Command::from_value(command).is_err());

    let mut snapshot = Snapshot::default().into_value().unwrap();
    let Value::Record { type_name, fields } = &mut snapshot else {
        panic!("snapshot record")
    };
    assert_eq!(type_name, "agent.snapshot/v11");
    assert!(fields.contains_key("capability_grants"));
    assert!(fields.contains_key("tool_selections"));
    *type_name = "agent.snapshot/v2".into();
    assert!(Snapshot::from_value(snapshot).is_err());

    let directory = capability::service::contract();
    directory.validate().unwrap();
    assert_eq!(directory.interface.key(), "agent.capabilities/v1");
    assert_eq!(
        directory
            .methods
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["register", "snapshot"]
    );
    let context = components::context::contract();
    assert!(context.types.contains_key("agent.recovery_state/v3"));
    assert!(
        context
            .types
            .contains_key("agent.context_materialization/v3")
    );
    assert!(
        !context
            .types
            .contains_key("agent.context_materialization/v2")
    );
    assert!(
        context
            .types
            .contains_key("agent.runtime_projection_entry/v1")
    );
}

#[test]
fn runtime_control_commands_roundtrip_with_explicit_new_wire_identity() {
    for command in [
        Command::SetThinking {
            agent: Some(7),
            thinking: Some(thinking::Thinking::High),
        },
        Command::Interject {
            agent: 7,
            text: "ordered".into(),
        },
        Command::StopCurrent {
            agent: 7,
            force: false,
        },
        Command::StopCurrent {
            agent: 7,
            force: true,
        },
        Command::ClearSession { agent: 7 },
        Command::SetSupervisor {
            agent: 7,
            enabled: true,
        },
    ] {
        let expected = serde_json::to_value(&command).unwrap();
        let wire = command.into_value().unwrap();
        assert!(matches!(
            &wire,
            Value::Variant { type_name, .. }
            if type_name == "agent.command/v13"
        ));
        let actual = Command::from_value(wire).unwrap();
        assert_eq!(serde_json::to_value(actual).unwrap(), expected);
    }
}

#[test]
fn runtime_materialization_roundtrips_v3_and_rejects_v2() {
    use magumu_run_controller::RuntimeContextBuilderExt;
    let session = Session {
        id: 1,
        messages: vec![],
        summaries: vec![],
        context_tokens: 0,
        context_revision: 0,
        recovery: RecoveryState::default(),
    };
    let projected = ContextBuilder {
        limit: 32_768,
        output_reserve: 4096,
        margin: 1024,
    }
    .materialize_frozen(&session, "", "", &[], &DemoModel, "test")
    .unwrap();
    let expected = serde_json::to_value(&projected.materialization).unwrap();
    let mut wire = projected.materialization.into_value().unwrap();
    let current = ContextMaterialization::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(current).unwrap(), expected);
    let Value::Record { type_name, fields } = &mut wire else {
        panic!("materialization record")
    };
    assert_eq!(type_name, "agent.context_materialization/v3");
    assert!(fields.contains_key("runtime"));
    *type_name = "agent.context_materialization/v2".into();
    assert!(ContextMaterialization::from_value(wire).is_err());
}

#[test]
fn combined_control_contract_keeps_every_models_and_runtime_field() {
    let contract = components::coordinator::contract();
    assert_eq!(contract.interface.key(), "agent.coordinator/v7");
    let Shape::Record(snapshot) = &contract.types["agent.snapshot/v11"] else {
        panic!("snapshot record");
    };
    for field in [
        "thinking",
        "agent_thinking",
        "run_sessions",
        "subagents",
        "supervisors",
        "interjections",
        "workspace_failures",
        "workspace_recoveries",
    ] {
        assert!(snapshot.contains_key(field), "{field}");
    }
    let Shape::Variant(command) = &contract.types["agent.command/v13"] else {
        panic!("command variant");
    };
    for variant in [
        "SetThinking",
        "ClearSession",
        "Interject",
        "StopCurrent",
        "SetSupervisor",
        "ChangeModel",
        "RetryAgentWorkspace",
    ] {
        assert!(command.contains_key(variant), "{variant}");
    }
    // 观察流只传 sequence/kind，其 DTO 保持原形及原版本。
    let events = components::coordinator::EventStream::contract();
    assert_eq!(events.interface.key(), "agent.events/v2");
    assert_eq!(
        events.types["agent.event/v1"],
        Shape::Record(BTreeMap::from([
            ("sequence".into(), u64::shape(&mut BTreeMap::new())),
            ("kind".into(), Shape::Ref("agent.event_kind/v1".into())),
        ]),)
    );
}

#[test]
fn fixed_dtos_reject_old_json_unknown_fields_and_wrong_identity() {
    let request = ModelRequest {
        audit: None,
        thinking: None,
        cache_key: None,
        messages: vec![],
        tools: vec![],
        output_limit: None,
    };
    for identity in ["agent.model_request/v1", "agent.model_request/v2"] {
        let mut old = request.clone().into_value().unwrap();
        let Value::Record {
            ref mut type_name, ..
        } = old
        else {
            panic!("model request must be a record");
        };
        *type_name = identity.into();
        assert!(ModelRequest::from_value(old).is_err());
    }
    assert!(ModelRequest::from_value(Value::String("{}".into())).is_err());
    let mut value = request.into_value().unwrap();
    let Value::Record { ref mut fields, .. } = value else {
        panic!("record")
    };
    fields.insert("unexpected".into(), Value::Null);
    assert!(ModelRequest::from_value(value).is_err());
    let mut value = Error::Cancelled.into_value().unwrap();
    let Value::Variant {
        ref mut type_name, ..
    } = value
    else {
        panic!("variant")
    };
    *type_name = "untrusted.error/v1".into();
    assert!(Error::from_value(value).is_err());
}

#[tokio::test]
async fn native_tool_rejects_non_json_data_before_any_business_effect() {
    use composition_compat::{Data, Effect, Object};
    use std::cell::Cell;
    struct Counter(Rc<Cell<u64>>);
    impl Tool for Counter {
        fn execute(
            &self,
            _: ToolContext,
            _: serde_json::Value,
        ) -> LocalFuture<Result<serde_json::Value>> {
            self.0.set(self.0.get() + 1);
            Box::pin(async { Ok(serde_json::json!({})) })
        }
    }
    tokio::task::LocalSet::new()
        .run_until(async {
            for admitted in [true, false] {
                let application = Application::new();
                application.start().await.unwrap();
                let tools = Tools::in_application(application.clone());
                let count = Rc::new(Cell::new(0));
                let _registration = tools
                    .register(
                        ToolSpec {
                            default_policy: None,
                            name: "test.data".into(),
                            description: "data boundary".into(),
                            input: serde_json::json!({"type": "object"}),
                            output: serde_json::json!({"type": "object"}),
                            generation: 0,
                            permission: Permission::Read,
                            parallel: true,
                        },
                        Counter(count.clone()),
                    )
                    .unwrap();
                tools.ready().await.unwrap();
                let name = components::tool::contract(&tools.snapshot()[0])
                    .interface
                    .key();
                let scope = application
                    .scope("test.data", vec![name.clone()])
                    .await
                    .unwrap();
                let object = scope.require(&name).await.unwrap();
                let checked = Rc::new(Cell::new(false));
                let proof = checked.clone();
                let observer = Object::export(
                    &application.executor(),
                    scope.context(),
                    components::tool::observer_contract(),
                    move |_, method, _| {
                        let proof = proof.clone();
                        Box::pin(async move {
                            assert_eq!(method, "authorize");
                            proof.set(true);
                            let result = if admitted {
                                Ok(())
                            } else {
                                Err(Error::Cancelled)
                            };
                            Ok(Effect::read(result.into_value()?))
                        })
                    },
                )
                .unwrap();
                let input = components::tool::Invocation {
                    subject: ExecutionSubject::Task(2),
                    agent: 1,
                    task: 2,
                    run: 3,
                    workspace: std::env::current_dir().unwrap().into(),
                    arguments: Data::Bytes(vec![0, 255]),
                }
                .into_value()
                .unwrap();
                let output = scope
                    .call(
                        &object,
                        "execute",
                        vec![input, Value::Object(observer)],
                    )
                    .await
                    .unwrap();
                let result =
                    <Result<ToolOutput> as ComponentValue>::from_value(output)
                        .unwrap();
                if admitted {
                    assert!(matches!(result, Err(Error::InvalidArguments(_))));
                } else {
                    assert!(matches!(result, Err(Error::Cancelled)));
                }
                assert!(checked.get());
                assert_eq!(count.get(), 0);
                scope.close().await.unwrap();
                application.shutdown().await.unwrap();
                assert_eq!(application.executor().live_endpoints(), 0);
            }
        })
        .await;
}

#[tokio::test]
async fn generated_coordinator_and_event_clients_keep_typed_errors_and_receipts()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            // 准备：普通协调器与公开 v2 客户端共享同一权威。
            let application = Application::new();
            let models = BTreeMap::from([(
                "test".into(),
                Rc::new(DemoModel) as Rc<dyn Model>,
            )]);
            let client = start_in_application(
                application.clone(),
                AgentSettings::demo(),
                models,
                Tools::in_application(application.clone()),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            client.snapshot().await.unwrap();
            let scope = application
                .scope(
                    "test.protocol",
                    vec![components::coordinator::INTERFACE.into()],
                )
                .await
                .unwrap();
            let object = scope
                .require(components::coordinator::INTERFACE)
                .await
                .unwrap();
            let service =
                components::coordinator::CoordinatorServiceClient::new(
                    object.clone(),
                    scope.context(),
                )
                .unwrap();
            let subscription = service.subscribe().await.unwrap();
            let events = components::coordinator::EventStreamClient::new(
                subscription.object.clone(),
                scope.context(),
            )
            .unwrap();

            // 触发与断言：结构化命令、快照和事件；业务修订错误不能变成桥接字符串。
            let task = service
                .command(Command::CreateTask {
                    title: "typed".into(),
                    acceptance: "observable fields".into(),
                    parent: None,
                    dependencies: vec![],
                })
                .await
                .unwrap()
                .unwrap();
            let event = events.next().await.unwrap().unwrap();
            assert!(matches!(event.kind, EventKind::Changed));
            assert_eq!(
                service.snapshot().await.unwrap().unwrap().tasks[&task].title,
                "typed"
            );
            let failure = service
                .command(Command::Cancel {
                    task,
                    revision: 41,
                    cascade: false,
                })
                .await
                .unwrap();
            assert!(matches!(
                failure,
                Err(Error::Conflict {
                    expected: 41,
                    actual: 0
                })
            ));
            assert!(
                scope
                    .call(&object, "command", vec![Value::String("{}".into())])
                    .await
                    .is_err()
            );
            events.close().await.unwrap();
            assert_eq!(
                events.next().await.unwrap().unwrap_err(),
                Error::Cancelled
            );

            // 回收：订阅回执随调用 Scope 释放，不依赖脚本 GC。
            drop(events);
            drop(subscription);
            scope.close().await.unwrap();
            client.shutdown().await.unwrap();
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn adapter_returns_configuration_error_inside_the_business_result() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            application.start().await.unwrap();
            components::adapter::install_builtin(&application)
                .await
                .unwrap();
            let version = components::adapter::ADAPTER_PROTOCOL_MAJOR;
            let name = components::adapter::interface(
                components::adapter::OPENAI,
                version,
            );
            let scope = application
                .scope("test.adapter-error", vec![name.clone()])
                .await
                .unwrap();
            let object = scope.require(&name).await.unwrap();
            let factory = components::adapter::AdapterFactoryClient::new_at(
                object,
                scope.context(),
                components::adapter::contract(
                    components::adapter::OPENAI,
                    version,
                )
                .interface,
            )
            .unwrap();
            let provider: ProviderConfig =
                serde_json::from_value(serde_json::json!({
                    "name": "invalid",
                    "adapter": "openai-chat-completions",
                    "endpoint": "not a URL",
                    "models": [{
                        "name": "test",
                        "model": "remote",
                        "context_length": 8192,
                        "max_output_tokens": 1024
                    }]
                }))
                .unwrap();
            let request = components::adapter::OpenRequest {
                model: provider.models[0].clone(),
                provider,
            };
            let result = factory.open(request).await.unwrap();
            assert!(matches!(result, Err(Error::Configuration(_))));
            scope.close().await.unwrap();
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}
