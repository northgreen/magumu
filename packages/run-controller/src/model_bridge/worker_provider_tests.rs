//! 同Provider复用已装配客户端：多Run跨域、全局配额和凭据一次获取。
use super::*;
const RUNS: usize = 12;

fn body(responses: bool) -> String {
    if responses {
        format!(
            "data: {}\n\n",
            serde_json::json!({
                "type": "response.completed", "response": {
                "status": "completed", "usage": {"input_tokens":123,"output_tokens":7}, "output": [{
                        "type": "message", "id": "msg_1", "role": "assistant",
                        "status": "completed", "content": [{
                            "type": "output_text", "text": "worker reply"
                        }]
                    }]
                }
            })
        )
    } else {
        concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"worker reply\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":123,\"completion_tokens\":7}}\n\n",
            "data: [DONE]\n\n",
        ).into()
    }
}
async fn serve(
    listener: tokio::net::TcpListener,
    responses: bool,
    limit: usize,
) {
    for _ in 0..RUNS / limit {
        let mut pending = Vec::new();
        for _ in 0..limit {
            let (mut socket, _) = listener.accept().await.unwrap();
            receive(&mut socket).await;
            pending.push(socket);
        }
        // 在真实发送边缘保持已占用槽；其余Run必须仍在外围排队。
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(30),
                listener.accept()
            )
            .await
            .is_err(),
            "HTTP在途数量超过全局Provider max_concurrent"
        );
        let body = body(responses);
        for mut socket in pending {
            socket.write_all(format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()
            ).as_bytes()).await.unwrap();
        }
    }
}
async fn generate_run(app: &Application, interface: &str) {
    let scope = app
        .scope("same-provider.run", vec![interface.into()])
        .await
        .unwrap();
    let object = scope.require(interface).await.unwrap();
    let client = crate::components::model::ModelServiceClient::new_at(
        object.clone(),
        scope.context(),
        object.contract().interface.clone(),
    )
    .unwrap();
    let cancel = tokio_util::sync::CancellationToken::new();
    let events = Rc::new(RefCell::new(Vec::new()));
    let observer = Rc::new(Observer {
        main: std::thread::current().id(),
        events: events.clone(),
        cancel: cancel.clone(),
    })
    .export(&app.executor(), scope.context())
    .unwrap();
    assert!(
        client
            .tokens(TokenInput::Text("same provider count".into()))
            .await
            .unwrap()
            > 0
    );
    client
        .generate(
            ModelRequest {
                audit: None,
                thinking: None,
                cache_key: None,
                messages: vec![Message::text("user", "same provider run")],
                tools: vec![],
                output_limit: Some(32),
            },
            ObjectRef::new(observer).unwrap(),
        )
        .await
        .unwrap()
        .unwrap();
    cancel.cancel();
    assert!(events.borrow().iter().any(|event| matches!(event, ModelEvent::Text(text) if text == "worker reply")));
    assert!(
        events
            .borrow()
            .iter()
            .any(|event| matches!(event, ModelEvent::UsageDetails(usage)
        if usage.input == 123 && usage.output == 7)),
        "实际绝对usage须完整跨域回传"
    );
    scope.close().await.unwrap();
}

async fn verify_managed_count(app: &Application, alias: &str) {
    use crate::model_bridge::paged_count::{PagedCountOutcome, publish_source};
    use composition_compat::{in_context, portable::CallContext};
    use std::cell::Cell;
    use tokio_util::sync::CancellationToken;

    let run = app.scope("same-provider.paged-run", vec![]).await.unwrap();
    let context =
        CallContext::local(run.context(), run.context(), app.executor());
    let pulls = Rc::new(Cell::new(0));
    let reads = pulls.clone();
    let source =
        publish_source(&context, CancellationToken::new(), move |_| {
            let pull = reads.get();
            reads.set(pull + 1);
            Box::pin(async move {
                Ok((pull == 0)
                    .then(|| vec![Message::text("user", "same provider run")]))
            })
        })
        .unwrap();
    let header = magumu_agent::model::Request {
        id: "same-provider.paged-count".into(),
        messages: vec![],
        tools: vec![],
        thinking: magumu_agent::model::Thinking::Adaptive,
        output_limit: Some(32),
        cache_key: None,
    };
    let outcome = in_context(
        run.context(),
        crate::components::model::count_paged(app, alias, header, source),
    )
    .await
    .unwrap();
    assert_eq!(outcome, PagedCountOutcome::Counted(123));
    assert_eq!(
        pulls.get(),
        2,
        "the managed source must be read through EOF"
    );
    run.close().await.unwrap();
}

pub(super) async fn scenario(observed: Threads, responses: bool, limit: usize) {
    let main = std::thread::current().id();
    let root = tempfile::tempdir().unwrap();
    let marker = root.path().join("credential-count");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let mut request = request("same-provider", &endpoint, responses);
    request.provider.max_concurrent = limit;
    request.provider.adapter_version = ADAPTER_PROTOCOL_MAJOR;
    request.provider.api_key = Some(crate::credentials::CredentialSource::Command(
        crate::credentials::CredentialCommand {
            argv: vec!["python3".into(), "-c".into(),
                "import pathlib,sys,time; p=pathlib.Path(sys.argv[1]); p.write_text(str(int(p.read_text())+1) if p.exists() else '1'); time.sleep(0.03); print('worker-test-secret')".into(),
                marker.to_string_lossy().into_owned()],
            timeout_ms: 3000,
        },
    ));
    let app = Application::new();
    app.start().await.unwrap();
    app.configure_execution(composition_host::ExecutionSettings {
        workers: 2,
        ..Default::default()
    })
    .await
    .unwrap();
    observed.select(&app);
    crate::network_audit::install(
        &app,
        crate::network_audit::Settings {
            mode: crate::network_audit::Mode::Required,
            ..Default::default()
        },
        Some(root.path().join("audit")),
    )
    .await
    .unwrap();
    install_builtin_with_attachments(
        &app,
        AttachmentStore::new(root.path().join("attachments")),
    )
    .await
    .unwrap();
    let models =
        crate::components::providers::install(&app, &[request.provider])
            .await
            .unwrap();
    let interface = crate::components::model::interface("same-provider/remote");
    let server = tokio::task::spawn_local(serve(listener, responses, limit));
    futures_util::future::join_all(
        (0..RUNS).map(|_| generate_run(&app, &interface)),
    )
    .await;
    server.await.unwrap();
    verify_managed_count(&app, "same-provider/remote").await;
    assert_eq!(
        std::fs::read_to_string(marker).unwrap(),
        "1",
        "跨域凭据命令须共享一次获取"
    );
    let page = magumu_model::network_audit::Client::new(app.clone())
        .page(0, 100)
        .await
        .unwrap();
    assert_eq!(page.records.len(), RUNS);
    drop(models);
    app.shutdown().await.unwrap();
    let observations = observed.0.lock().unwrap();
    for phase in ["create", "count", "generate", "drop"] {
        let threads: std::collections::HashSet<_> = observations
            .iter()
            .filter(|(event, value, _)| {
                event == "model_execution_domain" && value == phase
            })
            .map(|(_, _, thread)| *thread)
            .collect();
        assert_eq!(threads.len(), 2, "同Provider {phase}: {observations:?}");
        assert!(!threads.contains(&main));
    }
    assert_eq!(
        observations
            .iter()
            .filter(|(event, phase, _)| event == "model_execution_domain"
                && phase == "create")
            .count(),
        2,
        "12个Run应复用两个Factory，而非每请求创建"
    );
    assert_eq!(app.executor().live_endpoints(), 0);
}
