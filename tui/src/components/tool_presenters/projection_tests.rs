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
    execution: ToolExecution,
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
    assert!(!current.types.contains_key("ui.execution_view/v1"));
    let neutral = magumu_tool_presenter::ToolPresenter::contract();
    assert!(neutral.types.contains_key("ui.execution_view/v1"));
    assert!(neutral.types.contains_key("ui.display_failure/v1"));
    assert!(!neutral.types.contains_key("agent.tool_execution/v1"));
    assert!(!neutral.types.contains_key("agent.error/v8"));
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
            phase: magumu_orchestration::ModelTimeoutPhase::ResponseBody,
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
