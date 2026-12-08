//! Pi目录环境规则在独立进程验证，不修改并发测试的全局环境。
use magumu::model_catalog::discover;
use std::{path::PathBuf, process::Command};

#[test]
fn package_override_child() {
    let Some(root) = std::env::var_os("MAGUMU_CATALOG_TEST_ROOT") else {
        return;
    };
    let root = PathBuf::from(root);
    let discovery = discover(None).unwrap();
    assert_eq!(discovery.version, "1.5.2");
    assert_eq!(
        discovery.builtin.unwrap(),
        root.join(
            "package/node_modules/@earendil-works/pi-ai/dist/providers/data"
        )
    );
    assert_eq!(discovery.custom.unwrap(), root.join("agent/models.json"));
    let explicit = root.join("explicit.json");
    let selected = discover(Some(&explicit)).unwrap();
    assert_eq!(selected.builtin, Some(explicit));
    assert!(selected.custom.is_none(), "显式source完全覆盖自动发现");
}
#[test]
fn package_environment_precedes_path_and_keeps_explicit_source_highest() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let package = root.join("package");
    let data =
        package.join("node_modules/@earendil-works/pi-ai/dist/providers/data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(
        package.join("package.json"),
        r#"{"name":"@earendil-works/pi-coding-agent","version":"1.5.2"}"#,
    )
    .unwrap();
    std::fs::write(
        data.join(".manifest.json"),
        r#"{"generatedAt":"2026-11-26T00:00:00Z"}"#,
    )
    .unwrap();
    std::fs::create_dir(root.join("agent")).unwrap();
    std::fs::write(root.join("agent/models.json"), "{}").unwrap();
    std::fs::write(root.join("explicit.json"), "[]").unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "package_override_child", "--nocapture"])
        .env("MAGUMU_CATALOG_TEST_ROOT", root)
        .env("PI_PACKAGE_DIR", &package)
        .env("PI_CODING_AGENT_DIR", root.join("agent"))
        .env("HOME", root.join("empty-home"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
