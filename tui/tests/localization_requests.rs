//! 同一Actor冻结上下文在语言切换前后，经受管模型组件发送到真实回环HTTP。
use composition_host::Application;
use magumu_i18n::Locale;
use magumu_run_controller::{
    HttpModelSettings, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
#[path = "../../run-controller/tests/support/managed_http.rs"]
mod managed_http;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction},
    localization::{CONTROL, LocaleControlClient},
};
use managed_http::HttpModel;
use serde_json::Value;
use std::{collections::BTreeMap, rc::Rc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn locale_keeps_actual_system_tools_history_and_thinking_identical() {
    tokio::task::LocalSet::new()
        .run_until(check_requests())
        .await;
}

async fn check_requests() {
    let temporary = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (captured, mut requests) = mpsc::channel(3);
    let server = tokio::task::spawn_local(async move {
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().await.unwrap();
            captured
                .send(read_request(&mut stream).await)
                .await
                .unwrap();
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"历史原文\"}}]}\n\n",
                "data: [DONE]\n\n",
            );
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len(),
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        }
    });
    let app = Application::new();
    let tools = Tools::in_application(app.clone());
    let _registrations = tools.builtins().unwrap();
    let http = HttpModel::new(&HttpModelSettings {
        name: "fixture".into(),
        endpoint,
        model: "fixture".into(),
        api_key_env: None,
        api_key: None,
        timeouts: ModelTimeouts::default().into(),
    })
    .unwrap()
    .with_thinking_levels(vec![serde_json::from_str("\"high\"").unwrap()]);
    let mut config = magumu_run_controller::AgentSettings::demo();
    config.runtime_time = Some(std::time::UNIX_EPOCH);
    let magumu_run_controller::StartedSession {
        client,
        runtime: _runtime,
    } = start_in_application(
        app.clone(),
        config,
        BTreeMap::from([("demo".into(), Rc::new(http) as Rc<dyn Model>)]),
        tools,
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
    let agent = client
        .command(Command::CreateAgent {
            name: "locale".into(),
            role: "reviewer".into(),
            model: "demo".into(),
            workspace: temporary.path().into(),
        })
        .await
        .unwrap();
    let turn = client
        .command(Command::SendMessage {
            agent,
            text: "保留用户历史".into(),
            blocks: vec![],
        })
        .await
        .unwrap();
    let mut events = client.subscribe();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let state = client.snapshot().await.unwrap();
            if state.turns[&turn].execution.state == TaskState::Completed {
                break;
            }
            assert_ne!(state.turns[&turn].execution.state, TaskState::Failed);
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap();
    requests.recv().await.unwrap();
    let desktop = DesktopSession::mount(&client, Bindings::default())
        .await
        .unwrap();
    let scope = app
        .scope_root("test.locale", vec![CONTROL.into()])
        .await
        .unwrap();
    let control = LocaleControlClient::new(
        scope.require(CONTROL).await.unwrap(),
        scope.context(),
    )
    .unwrap();
    let model =
        magumu_run_controller::components::model::client(app.clone(), "demo");
    for language in [Locale::Chinese, Locale::English] {
        let status = control.status().await.unwrap().unwrap();
        control
            .select(status.revision, language)
            .await
            .unwrap()
            .unwrap();
        desktop
            .dispatch(InputAction::Prepare {
                width: 120,
                height: 35,
            })
            .await
            .unwrap();
        let mut request = client
            .inspect_context(ContextInspectionRequest {
                agent,
                draft: Some("冻结的临时正文".into()),
            })
            .await
            .unwrap()
            .request
            .unwrap();
        // 此分支尚无前台thinking设置；在同一冻结请求边缘显式使用高等级策略。
        request.thinking = Some(serde_json::from_str("\"high\"").unwrap());
        let (sender, mut receiver) = mpsc::channel(32);
        let (result, ()) = tokio::join!(
            model.generate(request, sender, CancellationToken::new()),
            async { while receiver.recv().await.is_some() {} },
        );
        result.unwrap();
    }
    let chinese = requests.recv().await.unwrap();
    let english = requests.recv().await.unwrap();
    let mut stable_chinese = chinese.clone();
    let mut stable_english = english.clone();
    for request in [&mut stable_chinese, &mut stable_english] {
        let tail = request["messages"].as_array_mut().unwrap().pop().unwrap();
        let body = tail["content"].as_str().unwrap();
        assert_eq!(tail["role"], "user");
        assert!(body.contains("[runtime context"), "{body}");
        // 此夹具使用原生 ContextService；应用装饰器负责注入 UI 语言。
        assert!(body.contains("有效语言：\"zh-CN\""), "{body}");
        assert!(body.ends_with("[/runtime context]\n"), "{body}");
    }
    assert_eq!(
        stable_chinese, stable_english,
        "稳定 system/tools/history/thinking 必须相同"
    );
    assert_eq!(english["reasoning_effort"], "high");
    assert_eq!(chinese["reasoning_effort"], "high");
    assert!(!chinese["tools"].as_array().unwrap().is_empty());
    let messages = chinese["messages"].as_array().unwrap();
    assert!(messages.iter().any(|m| m["role"] == "system"));
    assert!(messages.iter().any(|m| {
        m["content"]
            .as_str()
            .is_some_and(|body| body.contains("历史原文"))
    }));
    println!("LOCALE_HTTP requests=2 system/tools/history/thinking=identical");
    server.await.unwrap();
    scope.close().await.unwrap();
    desktop.close().await.unwrap();
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

async fn read_request(stream: &mut TcpStream) -> Value {
    let mut bytes = Vec::new();
    let end = loop {
        let mut block = [0; 4096];
        let count = stream.read(&mut block).await.unwrap();
        assert!(count > 0);
        bytes.extend_from_slice(&block[..count]);
        if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n")
        {
            break end + 4;
        }
    };
    let length = String::from_utf8_lossy(&bytes[..end])
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().unwrap())
        })
        .unwrap();
    while bytes.len() < end + length {
        let mut block = [0; 4096];
        let count = stream.read(&mut block).await.unwrap();
        assert!(count > 0);
        bytes.extend_from_slice(&block[..count]);
    }
    serde_json::from_slice(&bytes[end..end + length]).unwrap()
}
