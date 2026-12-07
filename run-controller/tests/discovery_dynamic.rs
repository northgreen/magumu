//! 固定宿主晚编译未知发现组件，真实 core require/call 与原生 ABI 验收。
use composition_compat::{Definition, Loader};
use composition_native::NativeLibrary;
use magumu_run_controller::{discovery, *};
use std::path::Path;
use tokio_util::sync::CancellationToken;

#[path = "../../compat-native/tests/dynamic/fixture.rs"]
mod fixture;

#[test]
fn fixed_host_constructs_unknown_adapter_discovery_component() {
    let mut fixture = fixture::Fixture::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dependencies = format!("magumu_run_controller={{path={root:?}}}");
    let (path, _) = fixture.build_with_dependencies(
        "discovery",
        include_str!("fixtures/discovery_module.rs"),
        &dependencies,
    );
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "isolated_discovery", "--ignored", "--nocapture"])
        .env("MAGUMU_DISCOVERY_TEST_MODULE", path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let directory = fixture.directory().to_owned();
    drop(fixture);
    assert!(!directory.exists());
}
#[test]
#[ignore = "由固定宿主测试在隔离子进程中调用"]
fn isolated_discovery() {
    let path = std::env::var_os("MAGUMU_DISCOVERY_TEST_MODULE").unwrap();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(
            tokio::task::LocalSet::new().run_until(scenario(Path::new(&path))),
        );
}
async fn scenario(path: &Path) {
    let application = Application::new();
    application.start().await.unwrap();
    components::adapter::install_builtin(&application)
        .await
        .unwrap();
    let mut provider: ProviderConfig =
        serde_json::from_value(serde_json::json!({
            "name":"native", "adapter":"openai-chat-completions",
            "endpoint":"http://127.0.0.1:1/never",
            "discovery":{"endpoint":"http://127.0.0.1:1/explicit-models"},
            "models":[{"name":"active","model":"active",
                "context_length":8192,"max_output_tokens":128}]
        }))
        .unwrap();
    components::providers::install(
        &application,
        std::slice::from_ref(&provider),
    )
    .await
    .unwrap();
    provider.adapter = "late-discovery".into();
    let missing =
        discovery::refresh(&application, &provider, CancellationToken::new())
            .await;
    assert!(missing.is_err(), "未发布可选发现能力时不能回退到OpenAI协议");
    // 仅加载测试显式编译的可信模块；固定宿主不链接未知实现。
    let library = unsafe { NativeLibrary::open_versioned(path) }.unwrap();
    let contract = library.contract().clone();
    assert_eq!(contract, discovery::protocol::contract(&provider.adapter));
    let interface =
        application.interfaces().declare_contract(contract).unwrap();
    let mut loader =
        Loader::new(application.executor(), application.interfaces());
    loader.backend("native-discovery", library.clone()).unwrap();
    let component = application
        .mount(
            loader
                .load(Definition {
                    name: "unknown-discovery".into(),
                    backend: "native-discovery".into(),
                    source: String::new(),
                    inject: vec![],
                    provide: vec![interface.clone()],
                })
                .unwrap(),
            composition_core::View::default(),
        )
        .await
        .unwrap();
    let candidates =
        discovery::refresh(&application, &provider, CancellationToken::new())
            .await
            .unwrap();
    assert_eq!(candidates.models[0].id, "unknown-adapter/candidate");
    application.retire(component).await.unwrap();
    assert!(
        discovery::refresh(&application, &provider, CancellationToken::new())
            .await
            .is_err()
    );
    application.shutdown().await.unwrap();
    drop(loader);
    assert!(library.try_close().is_ok());
}
