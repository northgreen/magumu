//! 相同生成客户端、实际展示目录与 Desktop 验收两种部署
use super::{fixture::Fixture, native};
use composition_compat::{
    ComponentValue, Error, ExportObject, ObjectRef, Value,
};
use composition_host::{ComponentAssembly, InstalledComponent, Scope};
use composition_native::NativeLibrary;
use magumu_tui::components::tool_presenters::wire;
#[path = "../../../tool-presenter-module/src/presenter.rs"]
mod full_presenter;
use full_presenter::{
    ToolPresenter as FullToolPresenter,
    ToolPresenterInputs as FullToolPresenterInputs,
};
use magumu_tui::components::{
    Document,
    tool_presenters::{
        self, Mode, Request, ToolPresenter, ToolPresenterClient,
        ToolPresenterInputs, ToolPresenterRegistryClient,
    },
};

#[tokio::test]
async fn real_presenter_builtin_and_late_ffi_have_equal_documents_and_display()
{
    tokio::task::LocalSet::new()
        .run_until(async {
            let host = std::env::current_exe().unwrap();
            let frozen = std::fs::read(&host).unwrap();
            let directory = tempfile::tempdir().unwrap();
            let path = native::compile_shared(directory.path()).await;
            assert_eq!(frozen, std::fs::read(&host).unwrap());
            // SAFETY: 只加载本测试从正式薄入口晚编译的本地库
            let library =
                unsafe { NativeLibrary::open_versioned(path) }.unwrap();
            let builtin = exercise(&library, false).await;
            let dynamic = exercise(&library, true).await;
            assert_eq!(builtin, dynamic, "完整 Document 与实际界面应相等");
            native::wait_for_instances_to_close(&library).await;
            assert!(library.try_close().is_ok());
        })
        .await;
}
async fn install(
    fixture: &Fixture,
    library: &NativeLibrary,
    external: bool,
) -> InstalledComponent {
    let app = &fixture.app;
    let prepared = if external {
        let library = library.clone();
        app.provide(library.contract().clone(), move |owner, executor| {
            let library = library.clone();
            Box::pin(async move { library.object(&executor, owner) })
        })
        .await
        .unwrap();
        use composition_compat::portable::factory::ComponentModule;
        let name = ComponentModule::interface_id().key();
        let scope = app
            .scope_root("presenter.prepare", vec![name.clone()])
            .await
            .unwrap();
        let object = scope.require(&name).await.unwrap();
        let prepared = app
            .prepare_component_module(
                object,
                scope.context(),
                ToolPresenterInputs {}.into_value().unwrap(),
            )
            .await
            .unwrap();
        scope.close().await.unwrap();
        prepared
    } else {
        FullToolPresenter::prepare(FullToolPresenterInputs {}).unwrap()
    };
    assert!(prepared.dependencies().is_empty());
    assert_eq!(
        prepared.contracts()[0].fingerprint().unwrap(),
        ToolPresenter::contract().fingerprint().unwrap(),
    );
    app.install_prepared(prepared).await.unwrap()
}
async fn client(fixture: &Fixture) -> (Scope, ToolPresenterClient) {
    let name = ToolPresenter::interface_id().key();
    let scope = fixture
        .app
        .scope_root(
            "presenter.consumer",
            vec![
                name.clone(),
                tool_presenters::INTERFACE.into(),
                fixture.binding_interface(),
            ],
        )
        .await
        .unwrap();
    let object = scope.require(&name).await.unwrap();
    let client = ToolPresenterClient::new(object, scope.context()).unwrap();
    (scope, client)
}
fn request(
    execution: magumu_orchestration::ToolExecution,
    mode: Mode,
) -> Request {
    Request {
        version: 2,
        mode,
        content_version: "same-record".into(),
        execution,
    }
}
async fn exercise(
    library: &NativeLibrary,
    external: bool,
) -> Vec<serde_json::Value> {
    let fixture = Fixture::new().await;
    fixture.run_task().await;
    let original = fixture.refresh().await;
    fixture.open_details().await;
    let original_detail = fixture.refresh().await;
    let installed = install(&fixture, library, external).await;
    let (scope, presenter) = client(&fixture).await;
    let snapshot = fixture.client.snapshot().await.unwrap();
    let source = snapshot.tools[0].clone();
    let mut documents = Vec::new();
    for mode in [Mode::Compact, Mode::Detail] {
        for (name, arguments, output) in [
            (
                "fs.read",
                serde_json::json!({
                    "path": "not-on-disk.rs",
                    "start_line": 51,
                }),
                serde_json::json!({"content":"fn main() { let n = 42; }\n"}),
            ),
            (
                "fs.patch",
                serde_json::json!({
                    "path": "f.rs",
                    "expected": "old\n",
                    "replacement": "new",
                }),
                serde_json::json!({"written":true}),
            ),
            (
                "process.exec",
                serde_json::json!({"program":"never-executed"}),
                serde_json::json!({
                    "exit_code": 7,
                    "stdout": "line\n".repeat(50),
                    "stderr": "ERR\u{1b}",
                }),
            ),
            (
                "sample.read",
                serde_json::json!({}),
                serde_json::json!({
                    "marker": "RAW_ONLY",
                    "count": 42,
                }),
            ),
        ] {
            let mut execution = source.clone();
            execution.name = name.into();
            execution.arguments = arguments;
            execution.output = Some(output);
            let input = request(execution, mode);
            let expected = FullToolPresenter::default()
                .project(input.clone())
                .await
                .unwrap();
            let actual = presenter.project(input).await.unwrap();
            assert_eq!(value(&actual), value(&expected));
            let text = serde_json::to_string(&actual).unwrap();
            assert!(!text.contains("\\u001b"));
            documents.push(value(&actual));
        }
    }
    let mut bad = request(source.clone(), Mode::Detail);
    bad.version = 3;
    assert!(matches!(
        presenter.project(bad).await,
        Err(Error::InvalidOperation(_))
    ));
    let object = scope
        .require(&ToolPresenter::interface_id().key())
        .await
        .unwrap();
    let registry = ToolPresenterRegistryClient::new(
        scope.require(tool_presenters::INTERFACE).await.unwrap(),
        scope.context(),
    )
    .unwrap();
    registry
        .register(
            tool_presenters::Registration {
                tool: fixture.spec.name.clone(),
                generation: fixture.spec.generation,
            },
            Value::Object(
                scope.require(&fixture.binding_interface()).await.unwrap(),
            ),
            ObjectRef::<ToolPresenter>::new(object).unwrap(),
        )
        .await
        .unwrap();
    let detail = fixture.refresh().await;
    assert!(
        detail.contains("RAW_ONLY") && detail.contains("42"),
        "{detail}"
    );
    assert_eq!(detail, original_detail, "同一工具详情不能因部署改变");
    fixture.close_details().await;
    let compact = fixture.refresh().await;
    assert!(compact.contains("RAW_ONLY"), "{compact}");
    assert!(!compact.contains("展示回退"), "{compact}");
    assert_eq!(compact, original, "默认卡片行为不能因部署改变");
    fixture.assert_original_result().await;
    scope.close().await.unwrap();
    installed.retire().await.unwrap();
    assert!(
        presenter
            .project(request(source, Mode::Compact))
            .await
            .is_err()
    );
    drop(presenter);
    fixture.shutdown().await;
    documents
}
fn value(document: &Document) -> serde_json::Value {
    serde_json::to_value(document).unwrap()
}
