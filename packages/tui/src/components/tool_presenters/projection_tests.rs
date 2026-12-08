//! 保留事故字段、旧名义协议及错误展示分类的边界回归。
use super::*;
use composition_compat::{Method, Shape};
#[path = "../../../../tool-presenter-module/src/baseline_tests.rs"]
mod baseline;

#[test]
fn tui_preserves_full_0376d3ac_contract_request_inputs_and_registration() {
    use baseline::{assert_frozen, payload};
    assert_frozen("presenter", presenter_contract());
    assert_frozen(
        "request",
        payload::<Request>("tool_presenter_request_snapshot"),
    );
    assert_frozen("inputs", payload::<ToolPresenterInputs>("assembly_input"));
    assert_frozen(
        "registration",
        payload::<Registration>("tool_presenter_registration_snapshot"),
    );
}

// 保留原请求结构断言；历史兼容性由上方真实基线 fixture 独立核验。
#[derive(Clone, composition_compat::ComponentValue)]
#[component_value(name = "ui.tool_presenter.request", version = 2)]
struct PreviousRequest {
    version: u32,
    mode: Mode,
    content_version: String,
    execution: magumu_session_api::ToolExecution1,
}

#[test]
fn legacy_contract_preserves_original_business_shapes_and_fingerprint() {
    let mut previous = Contract {
        interface: id("tool_presenter"),
        types: BTreeMap::new(),
        methods: BTreeMap::new(),
    };
    let arguments = vec![PreviousRequest::shape(&mut previous.types)];
    let output = Document::shape(&mut previous.types);
    previous
        .methods
        .insert("project".into(), Method { arguments, output });
    let current = presenter_contract();
    assert_eq!(
        current.fingerprint().unwrap(),
        previous.fingerprint().unwrap()
    );
    assert!(current.types.contains_key("agent.tool_execution/v1"));
    assert!(current.types.contains_key("agent.error/v8"));
    assert!(!current.types.contains_key("agent.error/v9"));
    assert!(!current.types.contains_key("ui.execution_view/v1"));
    let neutral = magumu_tool_presenter::ToolPresenter::contract();
    assert!(neutral.types.contains_key("ui.execution_view/v1"));
    assert!(neutral.types.contains_key("ui.display_failure/v1"));
    assert!(!neutral.types.contains_key("agent.tool_execution/v1"));
    assert!(!neutral.types.contains_key("agent.error/v8"));
    assert!(!neutral.types.contains_key("agent.error/v9"));
    assert_ne!(current.interface, neutral.interface);
    assert!(matches!(
        PreviousRequest::shape(&mut BTreeMap::new()),
        Shape::Ref(_)
    ));
}

fn source() -> ToolExecution {
    serde_json::from_value(serde_json::json!({
        "tool_session": "original-session", "tool_generation": 72,
        "approval": {"kind": "Policy", "source": "workspace",
            "rule": "read", "revision": 7},
        "id": "call", "run": 4, "agent": 1,
        "name": "fs.read", "arguments": {"path": "absent.rs"},
        "state": "failed", "output": {
            "text": "续片", "start_line": 72, "start_line_byte": 4096,
            "complete": false, "next": {"line": 73, "byte": 9000},
            "images": [{"src": "attachment:original", "alt": "原图"}]
        },
        "error": null, "progress": "等待工具", "started_ms": 11,
        "finished_ms": 23
    }))
    .unwrap()
}

#[test]
fn projection_preserves_binding_images_progress_and_all_error_labels() {
    let mut source = source();
    for error in [
        Error::PartialEffects("already written".into()),
        Error::Protocol("bad wire".into()),
        Error::ModelHttp {
            status: 429,
            code: Some("busy".into()),
            message: "稍后".into(),
            retry_after_ms: Some(83),
        },
        Error::ModelTimeout {
            phase: magumu_session_api::ModelTimeoutPhase::ResponseBody,
            timeout_ms: 42,
        },
    ] {
        source.error = Some(error.clone());
        let before = serde_json::to_value(&source).unwrap();
        let view = wire::execution_view(&source).unwrap();
        assert_eq!(view.tool_session, source.tool_session);
        assert_eq!(view.tool_generation, source.tool_generation);
        assert_eq!(
            view.approval,
            source
                .approval
                .as_ref()
                .map(|value| serde_json::to_value(value).unwrap())
        );
        assert_eq!(view.arguments, source.arguments);
        assert_eq!(view.output, source.output);
        assert_eq!(view.progress, source.progress);
        assert_eq!(view.started_ms, source.started_ms);
        assert_eq!(view.finished_ms, source.finished_ms);
        assert_eq!(view.id, source.id);
        assert_eq!(view.run, source.run);
        assert_eq!(view.agent, source.agent);
        assert_eq!(view.name, source.name);
        assert_eq!(view.state, source.state);
        assert_eq!(view.error.as_ref().unwrap().kind, error.kind());
        assert_eq!(view.error.as_ref().unwrap().message, error.to_string());
        assert_eq!(serde_json::to_value(&source).unwrap(), before);
        let original = Request {
            version: 2,
            mode: Mode::Detail,
            content_version: error.kind().into(),
            execution: source.clone(),
        };
        let decoded =
            Request::from_value(original.into_value().unwrap()).unwrap();
        assert_eq!(decoded.execution, source);
    }
}

#[test]
fn wire_bridge_validates_old_version_and_preserves_content_version() {
    let mut request = Request {
        version: 2,
        mode: Mode::Detail,
        content_version: "original-cache-key".into(),
        execution: source(),
    };
    let projected = request.presentation().unwrap();
    assert_eq!(projected.version, 1);
    assert_eq!(projected.content_version, request.content_version);
    assert_eq!(projected.mode, request.mode);
    request.version = 1;
    assert!(matches!(request.presentation(), Err(Error::Protocol(_))));
    request.version = 2;
    request.content_version.clear();
    assert!(matches!(request.presentation(), Err(Error::Protocol(_))));
    request.content_version = "x".repeat(129);
    assert!(matches!(request.presentation(), Err(Error::Protocol(_))));
}

#[test]
fn legacy_wire_keeps_original_record_and_error_nominal_identities() {
    let mut execution = source();
    execution.error = Some(Error::PartialEffects("already written".into()));
    let request = Request {
        version: 2,
        mode: Mode::Detail,
        content_version: "original-cache-key".into(),
        execution,
    };
    let Value::Record { type_name, fields } =
        request.clone().into_value().unwrap()
    else {
        panic!("旧请求必须保持名义记录");
    };
    assert_eq!(type_name, "ui.tool_presenter.request/v2");
    assert!(matches!(&fields["execution"], Value::Record {
        type_name, ..
    } if type_name == "agent.tool_execution/v1"));
    let decoded =
        Request::from_value(Value::Record { type_name, fields }).unwrap();
    assert_eq!(decoded.execution, request.execution);
    assert_eq!(decoded.content_version, request.content_version);
    let projected = decoded.presentation().unwrap();
    assert!(matches!(projected.execution.into_value().unwrap(),
        Value::Record { type_name, .. }
        if type_name == "ui.execution_view/v1"));
}

struct CountingLegacy {
    calls: Rc<std::cell::Cell<usize>>,
}

#[component_interface(
    namespace = "ui",
    name = "tool_presenter",
    version = 2,
    portable
)]
impl CountingLegacy {
    /// 仅记录已通过旧协议解码的实际调用。
    pub async fn project(
        &self,
        _request: Request,
    ) -> composition_compat::Result<Document> {
        self.calls.set(self.calls.get() + 1);
        Ok(Document::default())
    }
}

#[tokio::test]
async fn new_error_kinds_never_reach_frozen_handlers_and_keep_neutral_labels() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let scope = app
                .scope_root("presenter.frozen.errors", vec![])
                .await
                .unwrap();
            let calls = Rc::new(std::cell::Cell::new(0));
            let object = Rc::new(CountingLegacy {
                calls: calls.clone(),
            })
            .export(&app.executor(), scope.context())
            .unwrap();
            let client =
                ToolPresenterClient::new(object.clone(), scope.context())
                    .unwrap();
            let root = tempfile::tempdir().unwrap();
            let magumu_run_controller::StartedSession {
                client: business,
                runtime: _runtime,
            } = magumu_run_controller::start_in_application(
                app.clone(),
                magumu_run_controller::AgentSettings::demo(),
                BTreeMap::from([(
                    "demo".into(),
                    Rc::new(magumu_run_controller::DemoModel)
                        as Rc<dyn magumu_run_controller::Model>,
                )]),
                magumu_run_controller::Tools::in_application(app.clone()),
                magumu_run_controller::Journal::memory(),
                Default::default(),
            )
            .unwrap();
            let agent = business
                .command(magumu_session_api::Command::CreateAgent {
                    name: root
                        .path()
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into(),
                    role: "reviewer".into(),
                    model: "demo".into(),
                    workspace: root.path().into(),
                })
                .await
                .unwrap();
            let mut ui = crate::Ui::new(business.snapshot().await.unwrap());
            ui.last_area = ratatui::layout::Rect::new(0, 0, 120, 35);
            ui.tool_presenters
                .entries
                .insert(
                    ("fs.read".into(), 72),
                    Entry {
                        owner: scope.context().core_owner(),
                        tool: scope.context().identity(),
                        handler: object,
                    },
                    &scope.context(),
                )
                .unwrap();
            let state = Rc::new(RefCell::new(ui));
            let changes = watch::channel(0).0;
            // 已有协议确实可调用，避免用不可访问的对象制造零调用假象。
            client
                .project(Request {
                    version: 2,
                    mode: Mode::Detail,
                    content_version: "known-error".into(),
                    execution: source(),
                })
                .await
                .unwrap();
            assert_eq!(calls.get(), 1);
            for error in [
                Error::Compute(magumu_session_api::ComputeError::Busy),
                Error::RequestInterrupted,
            ] {
                let mut execution = source();
                execution.agent = agent;
                execution.tool_session = Some(app.instance_id().into());
                execution.error = Some(error.clone());
                let original = execution.clone();
                let request = Request {
                    version: 2,
                    mode: Mode::Detail,
                    content_version: error.kind().into(),
                    execution,
                };
                let neutral = request.presentation().unwrap();
                let failure = neutral.execution.error.as_ref().unwrap();
                assert_eq!(failure.kind, error.kind());
                assert_eq!(failure.message, error.to_string());
                assert_eq!(request.execution, original);
                assert!(client.project(request).await.is_err());
                assert_eq!(calls.get(), 1);
                state.borrow_mut().snapshot.tools = vec![original.clone()];
                preparation::prepare(&app, &scope.context(), &state, &changes)
                    .await
                    .unwrap();
                {
                    let state = state.borrow();
                    let view =
                        &state.tool_views[&(original.run, original.id.clone())];
                    assert_eq!(view.source, original);
                    assert!(view.error.is_some());
                    assert!(!view.blocks.as_ref().unwrap().is_empty());
                }
                assert_eq!(calls.get(), 1, "新错误走原宿主后备展示");
            }
            business.shutdown().await.unwrap();
            scope.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

proptest::proptest! {
    #[test]
    fn presentation_retains_original_binding_for_arbitrary_generations(
        session in proptest::option::of("[a-z0-9-]{0,64}"),
        generation in proptest::prelude::any::<u64>(),
        started in proptest::prelude::any::<u64>(),
        finished in proptest::option::of(proptest::prelude::any::<u64>()),
    ) {
        let mut execution = source();
        execution.tool_session = session.clone();
        execution.tool_generation = generation;
        execution.started_ms = started;
        execution.finished_ms = finished;
        let view = wire::execution_view(&execution).unwrap();
        proptest::prop_assert_eq!(view.tool_session, session);
        proptest::prop_assert_eq!(view.tool_generation, generation);
        proptest::prop_assert_eq!(view.started_ms, started);
        proptest::prop_assert_eq!(view.finished_ms, finished);
        proptest::prop_assert_eq!(view.output, execution.output);
    }
}
