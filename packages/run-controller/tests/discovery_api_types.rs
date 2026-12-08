//! 两个 API type 分别显式选择可选能力，复用同源 OpenAI models codec。
use composition_compat::{GuestContext, LocalExecutor, Object};
use magumu_run_controller::{discovery::protocol, *};
use std::rc::Rc;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use tokio_util::sync::CancellationToken;

// 内置Responses已正式导出发现；未知API仍必须显式发布自己的能力。
const RESPONSES: &str = "test-responses-discovery";
#[derive(composition_host::Component)]
#[component(contracts = vec![protocol::contract(RESPONSES)], exports = export)]
struct ResponsesDiscovery {
    #[input]
    application: Application,
}
fn export(
    instance: Rc<ResponsesDiscovery>,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Vec<Object>> {
    Ok(vec![protocol::export_openai(
        RESPONSES,
        &executor,
        owner,
        network_audit::Client::new(instance.application.clone()),
    )?])
}
#[tokio::test]
async fn api_types_select_their_own_component_and_share_http_codec() {
    tokio::task::LocalSet::new().run_until(scenario()).await;
}
async fn scenario() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::task::spawn_local(async move {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                assert_eq!(stream.read(&mut byte).await.unwrap(), 1);
                request.push(byte[0]);
            }
            assert!(request.starts_with(b"GET /explicit-list "));
            let body = r#"{"data":[{"id":"same-model"}]}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len(),
            );
            stream.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    let mut provider: ProviderConfig =
        serde_json::from_value(serde_json::json!({
            "name":"api", "adapter":"openai-chat-completions",
            "endpoint":"http://127.0.0.1:1/no-generation",
            "discovery":{"endpoint":format!("http://{address}/explicit-list")},
            "models":[]
        }))
        .unwrap();
    let application = Application::new();
    application.start().await.unwrap();
    components::adapter::install_builtin(&application)
        .await
        .unwrap();
    components::providers::install(
        &application,
        std::slice::from_ref(&provider),
    )
    .await
    .unwrap();
    let chat =
        discovery::refresh(&application, &provider, CancellationToken::new())
            .await
            .unwrap();
    provider.adapter = RESPONSES.into();
    assert!(
        discovery::refresh(&application, &provider, CancellationToken::new())
            .await
            .is_err(),
        "不能隐式复用Chat组件的发现能力"
    );
    application
        .install::<ResponsesDiscovery>(ResponsesDiscoveryInputs {
            application: application.clone(),
        })
        .await
        .unwrap();
    let responses =
        discovery::refresh(&application, &provider, CancellationToken::new())
            .await
            .unwrap();
    assert_eq!(chat.models, responses.models);
    server.await.unwrap();
    application.shutdown().await.unwrap();
}
