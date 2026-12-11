use magumu_run_controller::*;
use std::{cell::Cell, rc::Rc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn chat_and_discovery_share_peak_and_cancel_queued_attempts() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for chat_first in [false, true] {
                tokio::time::timeout(
                    Duration::from_secs(5),
                    scenario(chat_first),
                )
                .await
                .expect("cross-capability calls must drain");
            }
        })
        .await;
}

async fn scenario(chat_first: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let accepted = Rc::new(Cell::new(0));
    let active = Rc::new(Cell::new(0usize));
    let peak = Rc::new(Cell::new(0));
    let (release, resume) = tokio::sync::oneshot::channel();
    let (started, ready) = tokio::sync::oneshot::channel();
    let server = tokio::task::spawn_local({
        let accepted = accepted.clone();
        let peak = peak.clone();
        async move {
            let mut resume = Some(resume);
            let mut started = Some(started);
            let mut handlers = Vec::new();
            for _ in 0..2 {
                let (socket, _) = listener.accept().await.unwrap();
                accepted.set(accepted.get() + 1);
                active.set(active.get() + 1);
                peak.set(peak.get().max(active.get()));
                let gate = resume.take();
                let signal = started.take();
                let active = active.clone();
                handlers.push(tokio::task::spawn_local(async move {
                    respond(socket, gate, signal).await;
                    active.set(active.get() - 1);
                }));
            }
            for handler in handlers {
                handler.await.unwrap();
            }
        }
    });
    let provider: ProviderConfig = serde_json::from_value(serde_json::json!({
        "name":"shared", "adapter":"openai-chat-completions",
        "endpoint":format!("http://{address}/generate"), "max_concurrent":1,
        "discovery":{"endpoint":format!("http://{address}/models")},
        "models":[{"name":"active","model":"active",
            "context_length":8192,"max_output_tokens":128}]
    }))
    .unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    components::adapter::install_builtin(&app).await.unwrap();
    components::model_budget::install(&app, Some(4))
        .await
        .unwrap();
    let models =
        components::providers::install(&app, std::slice::from_ref(&provider))
            .await
            .unwrap();
    let model = models["shared/active"].clone();
    let first = tokio::task::spawn_local(call(
        app.clone(),
        provider.clone(),
        model.clone(),
        chat_first,
        CancellationToken::new(),
    ));
    ready.await.unwrap();
    let cancel = CancellationToken::new();
    let mut queued = tokio::task::spawn_local(call(
        app.clone(),
        provider.clone(),
        model.clone(),
        !chat_first,
        cancel.clone(),
    ));
    tokio::select! {
        result = &mut queued => panic!("queued call bypassed shared quota: {result:?}"),
        _ = tokio::time::sleep(Duration::from_millis(40)) => {},
    }
    cancel.cancel();
    assert_eq!(queued.await.unwrap(), Err(Error::Cancelled));
    assert_eq!(
        accepted.get(),
        1,
        "queued cancellation must never reach HTTP"
    );
    let mut next = tokio::task::spawn_local(call(
        app.clone(),
        provider,
        model,
        !chat_first,
        CancellationToken::new(),
    ));
    tokio::select! {
        result = &mut next => panic!("shared slot released before holder drained: {result:?}"),
        _ = tokio::time::sleep(Duration::from_millis(40)) => {},
    }
    assert_eq!(accepted.get(), 1);
    release.send(()).unwrap();
    first.await.unwrap().unwrap();
    next.await.unwrap().unwrap();
    server.await.unwrap();
    assert_eq!(accepted.get(), 2);
    assert_eq!(
        peak.get(),
        1,
        "max_concurrent=1 is shared across capabilities"
    );
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

async fn call(
    app: Application,
    provider: ProviderConfig,
    model: Rc<dyn Model>,
    chat: bool,
    cancel: CancellationToken,
) -> Result<()> {
    if !chat {
        let candidates = discovery::refresh(&app, &provider, cancel).await?;
        assert_eq!(candidates.models[0].id, "candidate");
        return Ok(());
    }
    let (sender, mut receiver) = tokio::sync::mpsc::channel(16);
    let draining = tokio::task::spawn_local(async move {
        while receiver.recv().await.is_some() {}
    });
    let result = model
        .generate(
            ModelRequest {
                audit: None,
                thinking: None,
                cache_key: None,
                messages: vec![Message::text("user", "quota probe")],
                tools: vec![],
                output_limit: Some(128),
            },
            sender,
            cancel,
        )
        .await;
    draining.await.unwrap();
    result
}

async fn respond(
    mut socket: TcpStream,
    gate: Option<tokio::sync::oneshot::Receiver<()>>,
    signal: Option<tokio::sync::oneshot::Sender<()>>,
) {
    let mut bytes = Vec::new();
    let header_end = loop {
        let mut chunk = [0; 4096];
        let n = socket.read(&mut chunk).await.unwrap();
        assert!(n > 0);
        bytes.extend_from_slice(&chunk[..n]);
        if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n")
        {
            break end + 4;
        }
    };
    let header = String::from_utf8_lossy(&bytes[..header_end]).into_owned();
    let length = header
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|value| value.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    while bytes.len() < header_end + length {
        let mut chunk = [0; 4096];
        let n = socket.read(&mut chunk).await.unwrap();
        assert!(n > 0);
        bytes.extend_from_slice(&chunk[..n]);
    }
    if let Some(signal) = signal {
        signal.send(()).unwrap();
    }
    if let Some(gate) = gate {
        gate.await.unwrap();
    }
    let (kind, body) = if header.starts_with("GET /models ") {
        ("application/json", r#"{"data":[{"id":"candidate"}]}"#)
    } else {
        assert!(header.starts_with("POST /generate "));
        (
            "text/event-stream",
            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":null}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
        )
    };
    socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
    socket.shutdown().await.unwrap();
}
