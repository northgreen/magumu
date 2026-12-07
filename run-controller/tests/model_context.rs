use magumu_context::PromptInstructionsExt;
use magumu_context::RUNTIME_RULES;
use magumu_run_controller::*;
use std::{cell::RefCell, collections::VecDeque, rc::Rc};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

#[test]
fn old_assistant_explanations_do_not_displace_new_read_evidence() {
    let recovered =
        serde_json::json!({"ok":true,"result":{"text":"CURRENT_FILE_BODY 可读取的真实正文"}})
            .to_string();
    let session = Session {
        recovery: RecoveryState::default(),
        id: 1,
        messages: vec![
            Message::text("user", "USER_CONSTRAINT_KEEP_VERBATIM"),
            Message::text("assistant", "过时的解释与计划 ".repeat(3000)),
            Message {
                run: None,
                finish: None,
                role: "assistant".into(),
                blocks: vec![],
                replay: None,
                recorded_at_ms: None,
                content: String::new(),
                calls: vec![ToolCall {
                    id: "restore".into(),
                    name: "history.read".into(),
                    arguments: serde_json::json!({}),
                }],
                call_id: None,
            },
            Message {
                run: None,
                finish: None,
                role: "tool".into(),
                blocks: vec![],
                replay: None,
                recorded_at_ms: None,
                content: recovered.clone(),
                calls: vec![],
                call_id: Some("restore".into()),
            },
        ],
        summaries: vec![],
        context_tokens: 0,
        context_revision: 0,
    };
    let (messages, _) = ContextBuilder {
        limit: 10000,
        output_reserve: 1000,
        margin: 512,
    }
    .build(&session, "system", "", &[], &DemoModel)
    .unwrap();
    assert_eq!(messages.last().unwrap().content, recovered);
    assert!(
        messages
            .iter()
            .any(|m| m.content == "USER_CONSTRAINT_KEEP_VERBATIM")
    );
    assert!(
        messages
            .iter()
            .any(|m| m.content.contains("历史助手消息摘录"))
    );
    assert_eq!(
        session.messages[1].content,
        "过时的解释与计划 ".repeat(3000)
    );
}
#[test]
fn newly_recovered_text_survives_pressure_from_older_tool_outputs() {
    let call = |id: &str, name: &str| Message {
        recorded_at_ms: None,
        run: None,
        finish: None,
        role: "assistant".into(),
        blocks: vec![],
        replay: None,
        content: String::new(),
        calls: vec![ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: serde_json::json!({}),
        }],
        call_id: None,
    };
    let result = |id: &str, content: String| Message {
        recorded_at_ms: None,
        run: None,
        finish: None,
        role: "tool".into(),
        blocks: vec![],
        replay: None,
        content,
        calls: vec![],
        call_id: Some(id.into()),
    };
    let recovered = serde_json::json!({
        "ok": true,
        "result": {
            "text": format!(
                "RECOVERED_REAL_TEXT {}",
                "actual file content ".repeat(65)
            )
        }
    })
    .to_string();
    let session = Session {
        recovery: RecoveryState::default(),
        id: 1,
        messages: vec![
            Message::text("user", "constraint ".repeat(380)),
            call("old1", "fs.read"),
            result(
                "old1",
                serde_json::json!({"ok":true,"result":{"content":"old text ".repeat(3000)}})
                    .to_string(),
            ),
            call("old2", "fs.read"),
            result(
                "old2",
                serde_json::json!({"ok":true,"result":{"content":"more old text ".repeat(3000)}})
                    .to_string(),
            ),
            call("restore", "history.read"),
            result("restore", recovered.clone()),
        ],
        summaries: vec![],
        context_tokens: 0,
        context_revision: 0,
    };
    let builder = ContextBuilder {
        // 压力针对历史负载；新增固定公共层独立计入硬预算。
        limit: 10000 + RUNTIME_RULES.len(),
        output_reserve: 1000,
        margin: 512,
    };
    // 旧事故负载保留；按公开 Request 计数补足用户约束，迫使旧工具
    // 经 2048/512/0 三级回收，最新恢复正文仍拥有硬预算余量。
    let mut session = session;
    // 与 ContextBuilder::build 使用同一公开组装入口，计入公共规范
    // 和角色层；实时尾部及恢复正文也参与完整 Request 基线计数。
    let mut baseline = vec![
        Message::text(
            "system",
            PromptInstructions::interactive("system").assemble(),
        ),
        runtime_context_message("Current Run ID: 4"),
    ];
    baseline.extend(session.messages.clone());
    baseline[4].content.clear();
    baseline[6].content.clear();
    let budget = builder.budget().unwrap();
    let target = budget * 4 / 5 - 64;
    let fixed = DemoModel.input_tokens(&baseline, &[]).unwrap();
    let bytes = target
        .checked_sub(fixed)
        .expect("恢复正文须为压力约束留下空间")
        .checked_mul(4)
        .expect("ASCII 压力负载大小溢出");
    assert!(bytes <= 1024 * 1024, "压力夹具超过 1MiB 上限");
    session.messages[0].content.push_str(&"c".repeat(bytes));
    baseline[2] = session.messages[0].clone();
    assert!(DemoModel.input_tokens(&baseline, &[]).unwrap() <= target);
    baseline[4] = session.messages[2].clone();
    baseline[6] = session.messages[4].clone();
    assert!(DemoModel.input_tokens(&baseline, &[]).unwrap() > budget);
    let original = serde_json::to_string(&session).unwrap();
    let (messages, tokens) = builder
        .build(&session, "system", "Current Run ID: 4", &[], &DemoModel)
        .unwrap();
    assert!(tokens <= builder.budget().unwrap());
    assert_eq!(
        messages.last().unwrap().content,
        recovered,
        "fresh history.read was folded again"
    );
    assert_eq!(serde_json::to_string(&session).unwrap(), original);
    assert!(
        messages
            .iter()
            .filter(|message| message.role == "tool")
            .take(2)
            .any(|message| {
                serde_json::from_str::<serde_json::Value>(&message.content)
                    .unwrap()["tool_result_preview"]
                    == ""
            })
    );
}

#[test]
fn oversized_fresh_batch_keeps_real_excerpt_instead_of_empty_reference() {
    let content = serde_json::json!({
        "ok": true,
        "result": {
            "content": format!(
                "REAL_CONTENT_SENTINEL {}",
                "document ".repeat(20000)
            )
        }
    })
    .to_string();
    let session = Session {
        recovery: RecoveryState::default(),
        id: 1,
        messages: vec![
            Message {
                run: None,
                finish: None,
                role: "assistant".into(),
                blocks: vec![],
                replay: None,
                recorded_at_ms: None,
                content: String::new(),
                calls: vec![ToolCall {
                    id: "read".into(),
                    name: "fs.read".into(),
                    arguments: serde_json::json!({}),
                }],
                call_id: None,
            },
            Message {
                run: None,
                finish: None,
                role: "tool".into(),
                blocks: vec![],
                replay: None,
                recorded_at_ms: None,
                content,
                calls: vec![],
                call_id: Some("read".into()),
            },
        ],
        summaries: vec![],
        context_tokens: 0,
        context_revision: 0,
    };
    let (messages, _) = ContextBuilder {
        limit: 10000,
        output_reserve: 1000,
        margin: 512,
    }
    .build(&session, "system", "", &[], &DemoModel)
    .unwrap();
    let result: serde_json::Value =
        serde_json::from_str(&messages.last().unwrap().content).unwrap();
    assert!(
        result["tool_result_preview"]
            .as_str()
            .unwrap()
            .starts_with("REAL_CONTENT_SENTINEL")
    );
    assert_eq!(result["ok"], true);
    assert!(messages[0].content.contains("预算预览不是权限拒绝"));
}

#[test]
fn large_tool_results_are_projected_with_recoverable_sources_not_deleted() {
    let content =
        serde_json::json!({"result":{"content":"长工具原文\n".repeat(4000)}})
            .to_string();
    let session = Session {
        recovery: RecoveryState::default(),
        id: 1,
        messages: vec![
            Message::text("user", "保留明确约束"),
            Message {
                run: None,
                finish: None,
                role: "assistant".into(),
                blocks: vec![],
                replay: None,
                recorded_at_ms: None,
                content: String::new(),
                calls: vec![ToolCall {
                    id: "c".into(),
                    name: "fs.read".into(),
                    arguments: serde_json::json!({"path":"a"}),
                }],
                call_id: None,
            },
            Message {
                run: None,
                finish: None,
                role: "tool".into(),
                blocks: vec![],
                replay: None,
                recorded_at_ms: None,
                content: content.clone(),
                calls: vec![],
                call_id: Some("c".into()),
            },
        ],
        summaries: vec![],
        context_tokens: 0,
        context_revision: 0,
    };
    let builder = ContextBuilder {
        limit: 10000,
        output_reserve: 1000,
        margin: 512,
    };
    let (messages, count) = builder
        .build(&session, "system", "Current Run ID: 4", &[], &DemoModel)
        .unwrap();
    assert!(count <= builder.budget().unwrap());
    assert_eq!(session.messages[2].content, content);
    let tool = messages.iter().find(|m| m.role == "tool").unwrap();
    let preview: serde_json::Value =
        serde_json::from_str(&tool.content).unwrap();
    assert_eq!(preview["source_message"], 2);
    assert_eq!(preview["truncated"], true);
    assert!(
        preview["read_with"]
            .as_str()
            .unwrap()
            .contains("history.read")
    );
    assert_eq!(tool.call_id.as_deref(), Some("c"));
    assert!(messages.iter().any(|m| m.content == "保留明确约束"));
}

#[tokio::test]
async fn chinese_summary_uses_host_owned_source_provenance() {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let session = Session {
            recovery: RecoveryState::default(),
            id: 1,
            messages: (0..8)
                .map(|i| Message::text("assistant", format!("原始消息{i}")))
                .collect(),
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
        };
        let model =
            Rc::new(ScriptedModel(RefCell::new(VecDeque::from([Ok(vec![
                ModelEvent::Text(
                    "目标：检查文件；已完成：读取；待办：验证。".into(),
                ),
                ModelEvent::Finished,
            ])]))));
        let summary = ContextBuilder {
            limit: 10000,
            output_reserve: 2000,
            margin: 512,
        }
        .compress(&session, model, CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
        assert_eq!(summary.start, 0);
        assert_eq!(summary.end, 4);
        assert_eq!(summary.source_digest, digest(&session.messages[..4]));
        assert!(summary.text.contains("来源消息 [0, 4)"));
    }
}

#[tokio::test]
async fn http_stream_reassembles_fragmented_utf8_and_tool_arguments() {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let listener =
            tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::task::spawn_local(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0; 8192];
            let n = socket.read(&mut buffer).await.unwrap();
            assert!(String::from_utf8_lossy(&buffer[..n]).contains("stream"));
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n").await.unwrap();
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"中文\",",
                "\"tool_calls\":[{\"index\":0,\"id\":\"call\",\"function\":{",
                "\"name\":\"fs.read\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}",
                "\r\n\r\ndata: {\"choices\":[{\"delta\":{\"tool_calls\":[{",
                "\"index\":0,\"function\":{\"arguments\":\"\\\"a\\\"}\"}}]},",
                "\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n"
            );
            for chunk in body.as_bytes().chunks(3) {
                socket.write_all(chunk).await.unwrap();
                tokio::task::yield_now().await;
            }
        });
        let model = HttpModel::new(&HttpModelSettings {
            name: "local".into(),
            endpoint: format!("http://{address}/v1/chat/completions"),
            model: "fake".into(),
            api_key_env: None,
            api_key: None,
            timeouts: Default::default(),
        })
        .unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        model
            .generate(
                ModelRequest {
                    audit: None,
                    thinking: None,
                    cache_key: None,
                    messages: vec![Message::text("user", "hi")],
                    tools: vec![],
                    output_limit: Some(100),
                },
                tx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let mut output = Vec::new();
        while let Some(event) = rx.recv().await {
            output.push(event);
        }
        assert_eq!(output.len(), 3);
        assert!(matches!(
            &output[0], ModelEvent::Text(value) if value == "中文"
        ));
        assert!(matches!(
            &output[1], ModelEvent::Call(call)
                if call.arguments == serde_json::json!({"path":"a"})
        ));
        // 受管模型以携带停止原因的End作为唯一终态。
        assert!(matches!(
            &output[2], ModelEvent::End(finish)
                if finish.reason == StopReason::ToolUse
        ));
        server.await.unwrap();
    }
}
#[tokio::test]
async fn http_cancellation_does_not_wait_for_remote_completion() {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let listener =
            tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::task::spawn_local(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0; 4096];
            assert!(socket.read(&mut buffer).await.unwrap() > 0);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n")
                .await
                .unwrap();
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        });
        let model = HttpModel::new(&HttpModelSettings {
            timeouts: Default::default(),
            name: "local".into(),
            endpoint: format!("http://{address}/v1/chat/completions"),
            model: "fake".into(),
            api_key_env: None,
            api_key: None,
        })
        .unwrap();
        let (tx, _) = tokio::sync::mpsc::channel(4);
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        tokio::task::spawn_local(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            stop.cancel();
        });
        assert_eq!(
            model
                .generate(
                    ModelRequest {
                        thinking: None,
                        audit: None,
                        cache_key: None,
                        messages: vec![],
                        tools: vec![],
                        output_limit: Some(100)
                    },
                    tx,
                    cancel
                )
                .await,
            Err(Error::Cancelled)
        );
        server.abort();
    }
}
#[tokio::test]
async fn compression_preserves_original_user_constraints_and_complete_tool_pairs()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let mut messages = vec![
            Message::text("user", "NEVER modify production"),
            Message {
                run: None,
                finish: None,
                role: "assistant".into(),
                blocks: vec![],
                replay: None,
                recorded_at_ms: None,
                content: "planned, not yet verified".into(),
                calls: vec![ToolCall {
                    id: "c".into(),
                    name: "fs.read".into(),
                    arguments: serde_json::json!({"path":"a"}),
                }],
                call_id: None,
            },
            Message {
                run: None,
                finish: None,
                role: "tool".into(),
                blocks: vec![],
                replay: None,
                recorded_at_ms: None,
                content: "found error E123 in core/a.rs".into(),
                calls: vec![],
                call_id: Some("c".into()),
            },
        ];
        messages.extend(
            (0..5).map(|i| Message::text("assistant", format!("recent {i}"))),
        );
        let mut session = Session {
            recovery: RecoveryState::default(),
            id: 1,
            messages,
            summaries: vec![],
            context_tokens: 0,
            context_revision: 1,
        };
        let before = session.messages.len();
        let model =
            Rc::new(ScriptedModel(RefCell::new(VecDeque::from([Ok(vec![
                ModelEvent::Text(
                    concat!(
                        "Goals: inspect. Constraints: source message 0. ",
                        "Decisions: none. Completed: read only, message 2. ",
                        "Pending: verification. Paths: core/a.rs E123"
                    )
                    .into(),
                ),
                ModelEvent::Finished,
            ])]))));
        let builder = ContextBuilder {
            limit: 12000,
            output_reserve: 2000,
            margin: 512,
        };
        let summary = builder
            .compress(&session, model.clone(), CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        assert!(summary.end >= 3);
        assert_eq!(
            summary.source_digest,
            digest(&session.messages[..summary.end])
        );
        session.summaries.push(summary);
        let (input, _) = builder
            .build(
                &session,
                "Reviewer system",
                "Current role read-only",
                &[],
                model.as_ref(),
            )
            .unwrap();
        assert!(input.iter().any(|m| m.content == "NEVER modify production"));
        assert!(input[0].content.contains("Reviewer system"));
        assert!(input[1].content.contains("Current role read-only"));
        assert_eq!(session.messages.len(), before);
        let tiny = ContextBuilder {
            limit: 100,
            output_reserve: 20,
            margin: 10,
        };
        assert!(matches!(
            tiny.build(
                &session,
                &"system".repeat(100),
                "",
                &[],
                model.as_ref()
            ),
            Err(Error::ContextBudgetExceeded)
        ));
    }
}
#[path = "support/managed_http.rs"]
mod managed_http;
use managed_http::HttpModel;
