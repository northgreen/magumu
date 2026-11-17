use next_agent::*;
use std::{cell::RefCell, collections::VecDeque, rc::Rc};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

#[test]
fn large_tool_results_are_projected_with_recoverable_sources_not_deleted() {
    let content = serde_json::json!({"result":{"content":"长工具原文\n".repeat(4000)}}).to_string();
    let session = Session {
        id: 1,
        messages: vec![
            Message::text("user", "保留明确约束"),
            Message {
                role: "assistant".into(),
                content: String::new(),
                calls: vec![ToolCall {
                    id: "c".into(),
                    name: "fs.read".into(),
                    arguments: serde_json::json!({"path":"a"}),
                }],
                call_id: None,
            },
            Message {
                role: "tool".into(),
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
    let preview: serde_json::Value = serde_json::from_str(&tool.content).unwrap();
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
    tokio::task::LocalSet::new()
        .run_until(async {
            let session = Session {
                id: 1,
                messages: (0..8)
                    .map(|i| Message::text("assistant", format!("原始消息{i}")))
                    .collect(),
                summaries: vec![],
                context_tokens: 0,
                context_revision: 0,
            };
            let model = Rc::new(ScriptedModel(RefCell::new(VecDeque::from([Ok(vec![
                ModelEvent::Text("目标：检查文件；已完成：读取；待办：验证。".into()),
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
        })
        .await;
}

#[tokio::test]
async fn http_stream_reassembles_fragmented_utf8_and_tool_arguments() {
    tokio::task::LocalSet::new().run_until(async{
    let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();let address=listener.local_addr().unwrap();
    let server=tokio::task::spawn_local(async move{
        let(mut socket,_)=listener.accept().await.unwrap();let mut buffer=[0;8192];let n=socket.read(&mut buffer).await.unwrap();assert!(String::from_utf8_lossy(&buffer[..n]).contains("stream"));
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n").await.unwrap();
        let body="data: {\"choices\":[{\"delta\":{\"content\":\"中文\",\"tool_calls\":[{\"index\":0,\"id\":\"call\",\"function\":{\"name\":\"fs.read\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\r\n\r\ndata: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"a\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n";
        for chunk in body.as_bytes().chunks(3){socket.write_all(chunk).await.unwrap();tokio::task::yield_now().await;}
    });
    let model=HttpModel::new(&ModelConfig{name:"local".into(),endpoint:format!("http://{address}/v1/chat/completions"),model:"fake".into(),api_key_env:None}).unwrap();
    let(tx,mut rx)=tokio::sync::mpsc::channel(16);model.generate(ModelRequest{messages:vec![Message::text("user","hi")],tools:vec![],output_limit:100},tx,CancellationToken::new()).await.unwrap();
    let mut output=Vec::new();while let Some(event)=rx.recv().await{output.push(event);}
    assert!(matches!(&output[0],ModelEvent::Text(v) if v=="中文"));assert!(matches!(&output[1],ModelEvent::Call(c) if c.arguments==serde_json::json!({"path":"a"})));assert!(matches!(output[2],ModelEvent::Finished));server.await.unwrap();
}).await;
}
#[tokio::test]
async fn http_cancellation_does_not_wait_for_remote_completion() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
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
            let model = HttpModel::new(&ModelConfig {
                name: "local".into(),
                endpoint: format!("http://{address}/v1/chat/completions"),
                model: "fake".into(),
                api_key_env: None,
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
                            messages: vec![],
                            tools: vec![],
                            output_limit: 100
                        },
                        tx,
                        cancel
                    )
                    .await,
                Err(Error::Cancelled)
            );
            server.abort();
        })
        .await;
}
#[tokio::test]
async fn compression_preserves_original_user_constraints_and_complete_tool_pairs() {
    tokio::task::LocalSet::new().run_until(async{
    let mut messages=vec![Message::text("user","NEVER modify production"),Message{role:"assistant".into(),content:"planned, not yet verified".into(),calls:vec![ToolCall{id:"c".into(),name:"fs.read".into(),arguments:serde_json::json!({"path":"a"})}],call_id:None},Message{role:"tool".into(),content:"found error E123 in core/a.rs".into(),calls:vec![],call_id:Some("c".into())}];
    messages.extend((0..5).map(|i|Message::text("assistant",format!("recent {i}"))));
    let mut session=Session{id:1,messages,summaries:vec![],context_tokens:0,context_revision:1};let before=session.messages.len();
    let model=Rc::new(ScriptedModel(RefCell::new(VecDeque::from([Ok(vec![ModelEvent::Text("Goals: inspect. Constraints: source message 0. Decisions: none. Completed: read only, message 2. Pending: verification. Paths: core/a.rs E123".into()),ModelEvent::Finished])]))));
    let builder=ContextBuilder{limit:12000,output_reserve:2000,margin:512};let summary=builder.compress(&session,model.clone(),CancellationToken::new()).await.unwrap().unwrap();assert!(summary.end>=3);assert_eq!(summary.source_digest,digest(&session.messages[..summary.end]));session.summaries.push(summary);
    let(input,_)=builder.build(&session,"Reviewer system","Current role read-only",&[],model.as_ref()).unwrap();assert!(input.iter().any(|m|m.content=="NEVER modify production"));assert!(input[0].content.contains("Reviewer system"));assert!(input[1].content.contains("Current role read-only"));assert_eq!(session.messages.len(),before);
    let tiny=ContextBuilder{limit:100,output_reserve:20,margin:10};assert!(matches!(tiny.build(&session,&"system".repeat(100),"",&[],model.as_ref()),Err(Error::ContextBudgetExceeded)));
}).await;
}
