#![allow(dead_code)]
use composition_compat::portable::{CallContext, ServiceRef};
use composition_host::{Application, Scope};
use magumu_agent::interfaces::{Control, ModelClient, Observer, Signal};
use magumu_agent::model::{ModelEvent, Request, Thinking};
use magumu_model::service::{Admission, Bindings};
use magumu_model::{AuditLink, Factory, FactoryClient, ProviderSettings};
use std::{cell::RefCell, rc::Rc};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub struct Harness {
    pub app: Application,
    pub owner: Scope,
    pub context: CallContext,
    pub factory: FactoryClient,
    pub model: ModelClient,
    pub observer: ServiceRef<Observer>,
    pub control: Control,
    pub signal: Rc<Signal>,
    pub events: Rc<RefCell<Vec<ModelEvent>>>,
    pub attempts: Rc<RefCell<Vec<u32>>>,
}
impl Harness {
    pub async fn new(provider: ProviderSettings) -> Self {
        Self::audited(provider, None).await
    }
    pub async fn audited(
        provider: ProviderSettings,
        audit_settings: Option<(
            magumu_model::network_audit::Settings,
            std::path::PathBuf,
        )>,
    ) -> Self {
        Self::linked(
            provider,
            audit_settings,
            Rc::new(RefCell::new(AuditLink::default())),
        )
        .await
    }
    pub async fn linked(
        provider: ProviderSettings,
        audit_settings: Option<(
            magumu_model::network_audit::Settings,
            std::path::PathBuf,
        )>,
        link: Rc<RefCell<AuditLink>>,
    ) -> Self {
        let app = Application::new();
        app.start().await.unwrap();
        let audit = if let Some((settings, root)) = audit_settings {
            magumu_model::network_audit::install(&app, settings, Some(root))
                .await
                .unwrap();
            Some(magumu_model::network_audit::Client::new(app.clone()))
        } else {
            None
        };
        let owner = app.scope("model.test", vec![]).await.unwrap();
        let context = CallContext::local(
            owner.context(),
            owner.context(),
            app.executor(),
        );
        let alias = provider.model_id(&provider.models[0]);
        let native = Factory::new(vec![provider], audit).unwrap();
        let factory = FactoryClient::new(
            context.publish(Rc::new(native)).unwrap(),
            context.clone(),
        )
        .unwrap();
        let attempts = Rc::new(RefCell::new(Vec::new()));
        let captured = attempts.clone();
        let admission = Admission(Rc::new(move |_, (attempt, _)| {
            captured.borrow_mut().push(attempt.ordinal);
            let link = link.borrow().clone();
            Box::pin(async move { Ok(Ok(link)) })
        }));
        let admission =
            ServiceRef::new(context.publish(Rc::new(admission)).unwrap())
                .unwrap();
        let model = factory
            .open(
                alias,
                Bindings {
                    admission,
                    attachments: None,
                },
            )
            .await
            .unwrap()
            .unwrap();
        let model = ModelClient::new(model.object, context.clone()).unwrap();
        let events = Rc::new(RefCell::new(Vec::new()));
        let captured = events.clone();
        let observer = Observer(Rc::new(move |_, event| {
            captured.borrow_mut().push(event);
            Box::pin(async { Ok(Ok(())) })
        }));
        let observer =
            ServiceRef::new(context.publish(Rc::new(observer)).unwrap())
                .unwrap();
        let signal = Rc::new(Signal::default());
        let control = Control {
            signal: ServiceRef::new(context.publish(signal.clone()).unwrap())
                .unwrap(),
        };
        Self {
            app,
            owner,
            context,
            factory,
            model,
            observer,
            control,
            signal,
            events,
            attempts,
        }
    }
    pub async fn generate(
        &self,
        request: Request,
    ) -> magumu_agent::CallResult<()> {
        self.model
            .generate(request, self.observer.clone(), self.control.clone())
            .await
            .unwrap()
    }
    pub async fn close(self) {
        self.owner.close().await.unwrap();
        self.app.shutdown().await.unwrap();
        assert_eq!(self.app.executor().live_endpoints(), 0);
    }
}
pub fn request(id: String) -> Request {
    Request {
        id,
        messages: vec![],
        tools: vec![],
        thinking: Thinking::Adaptive,
        output_limit: Some(64),
        cache_key: None,
    }
}
pub fn provider(endpoint: String, responses: bool) -> ProviderSettings {
    serde_json::from_value(serde_json::json!({
        "name": "local",
        "adapter": if responses { "openai-responses" }
            else { "openai-chat-completions" },
        "endpoint": endpoint,
        "options": {"prompt_cache": {"retention": "none"}},
        "models": [{"name": "generated", "model": "generated",
            "context_length": 8192}],
        "retry": {"max_attempts": 3, "initial_delay_ms": 1,
            "max_delay_ms": 2, "transport_errors": true}
    }))
    .unwrap()
}
pub async fn listener() -> (String, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    (
        format!("http://{}/generate", listener.local_addr().unwrap()),
        listener,
    )
}
pub struct Reply {
    pub status: u16,
    pub body: String,
    pub missing: usize,
}
pub async fn serve(
    listener: TcpListener,
    replies: Vec<Reply>,
) -> Vec<serde_json::Value> {
    let mut requests = Vec::new();
    for reply in replies {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut bytes = Vec::new();
        let boundary = loop {
            let mut chunk = [0; 4096];
            let count = socket.read(&mut chunk).await.unwrap();
            assert!(count > 0);
            bytes.extend_from_slice(&chunk[..count]);
            assert!(bytes.len() <= 1_048_576);
            if let Some(index) =
                bytes.windows(4).position(|part| part == b"\r\n\r\n")
            {
                break index + 4;
            }
        };
        let headers = String::from_utf8_lossy(&bytes[..boundary]);
        let length: usize = headers
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .map(|value| value.trim().parse().unwrap())
            })
            .unwrap();
        while bytes.len() - boundary < length {
            let mut chunk = [0; 4096];
            let count = socket.read(&mut chunk).await.unwrap();
            assert!(count > 0);
            bytes.extend_from_slice(&chunk[..count]);
        }
        requests.push(
            serde_json::from_slice(&bytes[boundary..boundary + length])
                .unwrap(),
        );
        let headers = format!(
            "HTTP/1.1 {} Test\r\nContent-Length: {}\r\n\
             Content-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            reply.status,
            reply.body.len() + reply.missing,
        );
        socket.write_all(headers.as_bytes()).await.unwrap();
        // 每字节切分同时覆盖跨块UTF-8与SSE边界。
        for byte in reply.body.as_bytes() {
            socket.write_all(&[*byte]).await.unwrap();
        }
    }
    requests
}
pub fn chat(text: &str) -> String {
    format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        serde_json::json!({"choices": [{"delta": {"content": text}}]}),
        serde_json::json!({"choices": [{"delta": {},
            "finish_reason": "stop"}]}),
    )
}
