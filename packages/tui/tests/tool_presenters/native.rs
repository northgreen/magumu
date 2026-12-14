//! 在运行中的宿主之后编译原生展示器；不重编译测试宿主或改动工具结果
use super::fixture::Fixture;
use composition_compat::{Object, Value};
use composition_host::Scope;
use composition_native::NativeLibrary;
use magumu_session_api::ToolSpec;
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
        .require(magumu_tui::components::tool_presenters::INTERFACE)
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
pub(super) async fn compile_presenter(
    directory: &Path,
    spec: &ToolSpec,
    version: &str,
) -> PathBuf {
    let packages = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_owned();
    let directory = directory.to_owned();
    let source = include_str!("../fixtures/tool_presenter.rs")
        .replace("TOOL_NAME", &format!("{:?}", spec.name))
        .replace("TOOL_GENERATION", &spec.generation.to_string())
        .replace("NATIVE_DISPLAY_VERSION", version);
    tokio::task::spawn_blocking(move || {
        compile_module(&packages, &directory, &source, false)
    })
    .await
    .unwrap()
}
pub(super) async fn compile_shared(directory: &Path) -> PathBuf {
    let packages = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_owned();
    let directory = directory.to_owned();
    let source = include_str!("../../../tool-presenter-module/src/lib.rs");
    tokio::task::spawn_blocking(move || {
        compile_module(&packages, &directory, source, true)
    })
    .await
    .unwrap()
}
fn compile_module(
    packages: &Path,
    directory: &Path,
    source: &str,
    shared: bool,
) -> PathBuf {
    let workspace = packages.parent().unwrap();
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace.join("target"));
    let artifacts = BuildArtifacts {
        target: target.join("debug"),
        package: format!(
            "late_tool_presenter_fixture_{}_{}",
            std::process::id(),
            if shared { "shared" } else { "legacy" }
        ),
    };
    let manifest = format!(
        r#"[package]
name={:?}
version="0.1.0"
edition="2024"
[lib]
crate-type=["cdylib"]
path="module.rs"
[dependencies]
composition_native={{path={:?}}}
composition_compat={{path={:?}}}
magumu_tool_presenter={{path={:?}}}
magumu_syntax_engine={{path={:?}}}
magumu_session_api={{path={:?}}}
magumu_tui={{path={:?}}}
serde={{version="1",features=["derive"]}}
serde_json="1"
[profile.dev]
debug=0
incremental=false
"#,
        artifacts.package,
        packages.join("compat-native"),
        packages.join("compat"),
        packages.join("tool-presenter"),
        packages.join("syntax-engine"),
        packages.join("session-api"),
        packages.join("tui"),
    );
    std::fs::copy(workspace.join("Cargo.lock"), directory.join("Cargo.lock"))
        .unwrap();
    std::fs::write(directory.join("Cargo.toml"), manifest).unwrap();
    std::fs::write(directory.join("module.rs"), source).unwrap();
    if shared {
        for name in ["wire.rs", "presenter.rs"] {
            std::fs::copy(
                packages.join("tool-presenter-module/src").join(name),
                directory.join(name),
            )
            .unwrap();
        }
    }
    if shared {
        let lint = std::process::Command::new("rtk")
            .args(["cargo", "clippy", "--offline", "--manifest-path"])
            .arg(directory.join("Cargo.toml"))
            .arg("--target-dir")
            .arg(&target)
            .args(["--", "-D", "warnings"])
            .output()
            .unwrap();
        assert!(
            lint.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&lint.stdout),
            String::from_utf8_lossy(&lint.stderr)
        );
    }
    let output = std::process::Command::new("rtk")
        .arg("cargo")
        .args(["build", "--offline", "--manifest-path"])
        .arg(directory.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let name = format!(
        "{}{}{}",
        std::env::consts::DLL_PREFIX,
        artifacts.package,
        std::env::consts::DLL_SUFFIX,
    );
    let destination = directory.join(&name);
    std::fs::copy(artifacts.target.join(name), &destination).unwrap();
    destination
}

/// 只删除当前进程的fixture产物，共享依赖及其他测试的映像不属于该租约
/// Drop也覆盖Cargo失败与复制失败的展开路径
struct BuildArtifacts {
    target: PathBuf,
    package: String,
}
impl Drop for BuildArtifacts {
    fn drop(&mut self) {
        let library =
            format!("{}{}", std::env::consts::DLL_PREFIX, self.package);
        for directory in [
            self.target.clone(),
            self.target.join("deps"),
            self.target.join(".fingerprint"),
        ] {
            let Ok(entries) = std::fs::read_dir(directory) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if ![&self.package, &library].iter().any(|prefix| {
                    name.strip_prefix(prefix.as_str())
                        .is_some_and(|rest| rest.starts_with(['-', '.']))
                }) {
                    continue;
                }
                let path = entry.path();
                let result = if path.is_dir() {
                    std::fs::remove_dir_all(&path)
                } else {
                    std::fs::remove_file(&path)
                };
                if let Err(error) = result {
                    eprintln!(
                        "无法回收fixture产物 {}: {error}",
                        path.display()
                    );
                }
            }
        }
    }
}

#[test]
fn fixture_artifacts_are_reclaimed_on_unwind_without_touching_dependencies() {
    let root = tempfile::tempdir().unwrap();
    let package = "late_tool_presenter_fixture_failure";
    let fingerprint = root
        .path()
        .join(".fingerprint")
        .join(format!("{package}-abc"));
    std::fs::create_dir_all(&fingerprint).unwrap();
    std::fs::create_dir_all(root.path().join("deps")).unwrap();
    let library = format!(
        "{}{package}{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    std::fs::write(root.path().join(&library), []).unwrap();
    std::fs::write(root.path().join("deps").join(&library), []).unwrap();
    let shared = root.path().join("deps/libcomposition_compat-shared.rlib");
    std::fs::write(&shared, []).unwrap();
    let result = std::panic::catch_unwind(|| {
        let _lease = BuildArtifacts {
            target: root.path().to_owned(),
            package: package.into(),
        };
        panic!("模拟构建失败");
    });
    assert!(result.is_err());
    assert!(!root.path().join(&library).exists());
    assert!(!root.path().join("deps").join(&library).exists());
    assert!(!fingerprint.exists());
    assert!(shared.exists());
}
