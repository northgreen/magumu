//! 在运行中的宿主之后编译原生展示器；不重编译测试宿主或改动工具结果
use super::fixture::Fixture;
use composition_compat::{Object, Value};
use composition_host::Scope;
use composition_native::NativeLibrary;
use next_agent::ToolSpec;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

pub(super) async fn activate(
    fixture: &Fixture,
    scope: &Scope,
    object: &Object,
) -> composition_compat::Result<Value> {
    let registry = scope
        .require(next_tui::components::tool_presenters::INTERFACE)
        .await
        .expect("展示目录必须仍然可用，不能把依赖缺失误作旧对象拒绝");
    let tool = scope
        .require(&fixture.binding_interface())
        .await
        .expect("只读工具绑定必须仍然可用");
    // activate来自晚编译模块的运行时契约，故意保留通用调用来验收未知接口
    scope
        .call(
            object,
            "activate",
            vec![Value::Object(registry), Value::Object(tool)],
        )
        .await
}
pub(super) async fn wait_for_instances_to_close(library: &NativeLibrary) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while library.live_instances() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("原生展示器实例必须在端点释放后归零");
}
pub(super) async fn compile_presenter(directory: &Path, spec: &ToolSpec, version: &str) -> PathBuf {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_owned();
    let directory = directory.to_owned();
    let registration =
        serde_json::to_string(&next_tui::components::tool_presenters::Registration {
            tool: spec.name.clone(),
            generation: spec.generation,
        })
        .unwrap();
    let source = include_str!("../fixtures/tool_presenter.rs")
        .replace("REGISTRATION_JSON", &registration)
        .replace("NATIVE_DISPLAY_VERSION", version);
    tokio::task::spawn_blocking(move || compile_module(&root, &directory, &source))
        .await
        .unwrap()
}
fn compile_module(root: &Path, directory: &Path, source: &str) -> PathBuf {
    let manifest = format!(
        r#"[package]
name="late_tool_presenter"
version="0.1.0"
edition="2024"
[lib]
crate-type=["cdylib"]
path="module.rs"
[dependencies]
composition_native={{path={:?}}}
composition_compat={{path={:?}}}
serde_json="1"
[profile.dev]
debug=0
incremental=false
"#,
        root.join("compat-native"),
        root.join("compat")
    );
    std::fs::write(directory.join("Cargo.toml"), manifest).unwrap();
    std::fs::write(directory.join("module.rs"), source).unwrap();
    let output = std::process::Command::new("cargo")
        .args(["build", "--offline", "--manifest-path"])
        .arg(directory.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(root.join("target"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    root.join("target/debug").join(format!(
        "{}late_tool_presenter{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX,
    ))
}
