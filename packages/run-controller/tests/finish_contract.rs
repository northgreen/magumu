//! 结束原因是持久化消息/请求的公共契约，不依赖具体供应商错误字符串
use magumu_run_controller::*;
use serde_json::json;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

#[tokio::test]
async fn default_and_null_limits_use_model_cap_in_actual_requests() {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        for explicit in [None, Some(serde_json::Value::Null), Some(json!(1024))]
        {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let expected = if explicit.as_ref().is_some_and(|v| v.is_number()) {
                1024
            } else {
                8192
            };
            let server = tokio::task::spawn_local(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = vec![];
                loop {
                    let mut block = [0; 4096];
                    let n = socket.read(&mut block).await.unwrap();
                    assert!(n > 0);
                    bytes.extend_from_slice(&block[..n]);
                    if let Some(end) =
                        bytes.windows(4).position(|b| b == b"\r\n\r\n")
                    {
                        let len = String::from_utf8_lossy(&bytes[..end])
                            .lines()
                            .find_map(|l| {
                                l.to_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|v| {
                                        v.trim().parse::<usize>().ok()
                                    })
                            })
                            .unwrap();
                        if bytes.len() >= end + 4 + len {
                            let body: serde_json::Value =
                                serde_json::from_slice(
                                    &bytes[end + 4..end + 4 + len],
                                )
                                .unwrap();
                            assert_eq!(body["max_tokens"], expected);
                            break;
                        }
                    }
                }
                let body = "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                socket
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\
                             Connection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
            });
            let mut model = json!({
                "name": "test",
                "model": "remote",
                "context_length": 32768,
                "max_output_tokens": 8192,
                "output_reserve": 2048
            });
            if let Some(limit) = explicit {
                model["output_limit"] = limit;
            }
            let definition: ProviderConfig = serde_json::from_value(json!({
                "name": "local",
                "adapter": "openai-chat-completions",
                "endpoint": format!("http://{address}"),
                "models": [model]
            }))
            .unwrap();
            definition.validate().unwrap();
            assert_eq!(definition.models[0].output_reserve(), 2048);
            let app = Application::new();
            app.start().await.unwrap();
            components::adapter::install_builtin(&app).await.unwrap();
            components::model_budget::install(&app, Some(4))
                .await
                .unwrap();
            let models = components::providers::install(&app, &[definition])
                .await
                .unwrap();
            let (tx, mut rx) = tokio::sync::mpsc::channel(8);
            models["local/test"]
                .generate(
                    ModelRequest {
                        audit: None,
                        thinking: None,
                        cache_key: None,
                        messages: vec![],
                        tools: vec![],
                        output_limit: None,
                    },
                    tx,
                    tokio_util::sync::CancellationToken::new(),
                )
                .await
                .unwrap();
            let mut end = None;
            while let Some(event) = rx.recv().await {
                if let ModelEvent::End(finish) = event {
                    end = Some(finish);
                }
            }
            assert_eq!(
                end,
                Some(ModelFinish {
                    reason: StopReason::Stop,
                    raw_reason: Some("stop".into())
                })
            );
            server.await.unwrap();
            app.shutdown().await.unwrap();
        }
    }
}

#[tokio::test]
async fn component_end_metadata_is_saved_in_history_and_request_without_finished_marker()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        for reason in [
            StopReason::Stop,
            StopReason::ToolUse,
            StopReason::Length,
            StopReason::ContentFilter,
            StopReason::Error,
            StopReason::Aborted,
        ] {
            let finish = ModelFinish {
                reason: reason.clone(),
                raw_reason: Some("provider_specific_reason".into()),
            };
            let script =
                ScriptedModel(RefCell::new(VecDeque::from([Ok(vec![
                    ModelEvent::Text("preserved reply".into()),
                    ModelEvent::End(finish.clone()),
                ])])));
            let dir = tempfile::tempdir().unwrap();
            let journal = dir.path().join("journal.jsonl");
            let (file, snapshot) = Journal::open(&journal).unwrap();
            let client = start(
                AgentSettings::demo(),
                BTreeMap::from([(
                    "test".into(),
                    Rc::new(script) as Rc<dyn Model>,
                )]),
                Tools::default(),
                file,
                snapshot,
            )
            .unwrap()
            .client;
            let agent = client
                .command(Command::CreateAgent {
                    name: "end".into(),
                    role: "reviewer".into(),
                    model: "test".into(),
                    workspace: dir.path().into(),
                })
                .await
                .unwrap();
            let task = client
                .command(Command::SendMessage {
                    agent,
                    text: "finish".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            let state = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let s = client.snapshot().await.unwrap();
                    if s.agents[&agent].current.is_none()
                        && !s.execution(task).unwrap().attempts.is_empty()
                    {
                        return s;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            let run = state.runs.values().next().unwrap();
            assert!(state.tasks.is_empty());
            assert_eq!(run.subject, ExecutionSubject::ConversationTurn(task));
            assert_eq!(
                run.requests.last().unwrap().finish,
                Some(finish.clone())
            );
            let session = &state.sessions[&state.agents[&agent].session];
            let message = session.messages.last().unwrap();
            assert_eq!(message.content, "preserved reply");
            assert_eq!(message.finish, Some(finish.clone()));
            assert_eq!(
                run.state,
                match reason {
                    StopReason::Stop | StopReason::ToolUse =>
                        RunState::Completed,
                    StopReason::Aborted => RunState::Cancelled,
                    _ => RunState::Failed,
                }
            );
            client.shutdown().await.unwrap();
            let (_, recovered) = Journal::open(&journal).unwrap();
            assert_eq!(
                recovered.runs[&run.id].requests.last().unwrap().finish,
                Some(finish)
            );
        }
    }
}

#[tokio::test]
async fn incomplete_end_only_component_cannot_commit_summary() {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let model =
            Rc::new(ScriptedModel(RefCell::new(VecDeque::from([Ok(vec![
                ModelEvent::Text("incomplete summary".into()),
                ModelEvent::End(ModelFinish {
                    reason: StopReason::Length,
                    raw_reason: Some("length".into()),
                }),
            ])]))));
        let session = Session {
            recovery: RecoveryState::default(),
            id: 1,
            messages: (0..8)
                .map(|_| Message::text("user", "history evidence"))
                .collect(),
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
        };
        let result = ContextBuilder {
            limit: 32768,
            output_reserve: 2048,
            margin: 512,
        }
        .compress(&session, model, tokio_util::sync::CancellationToken::new())
        .await;
        assert!(matches!(result, Err(Error::ModelIncomplete { .. })));
        assert!(session.summaries.is_empty());
    }
}
