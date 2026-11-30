//! 真实生产入口只信任官方清单：环境、项目同名库及未登记身份均不能成为后备。
#[path = "fixtures/acp_release.rs"]
mod acp_release;
use std::path::{Path, PathBuf};

fn fixture() -> tempfile::TempDir {
    let binary = std::env::var_os("MAGUMU_TEST_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_magumu").into());
    let release = acp_release::stage(&binary);
    std::fs::write(
        release.path().join("config.json"),
        r#"{
        "roles": [{"name":"implementer","system_prompt":"测试","tools":[]}],
        "providers": []
    }"#,
    )
    .unwrap();
    release
}
fn document(root: &Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(root.join("release-manifest.json")).unwrap()).unwrap()
}
fn write(root: &Path, document: &serde_json::Value) {
    std::fs::write(
        root.join("release-manifest.json"),
        serde_json::to_vec(document).unwrap(),
    )
    .unwrap();
}
fn rejected(root: &Path, expected: &str) {
    let output =
        std::process::Command::new(root.join(format!("magumu{}", std::env::consts::EXE_SUFFIX)))
            .args(["--acp-stdio", "--memory", "--no-log", "--config"])
            .arg(root.join("config.json"))
            .arg("--workspace")
            .arg(root)
            .current_dir(root)
            .env("HOME", root.join("home"))
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("MAGUMU_ACP_MODULE", root.join("untrusted.so"))
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains(expected), "{error}");
}
#[test]
fn absent_manifest_ignores_environment_and_same_named_neighbor() {
    let release = fixture();
    let root = release.path();
    let manifest = document(root);
    let module = manifest["modules"][0]["path"].as_str().unwrap();
    let source = root.join(module);
    std::fs::copy(&source, root.join("untrusted.so")).unwrap();
    std::fs::copy(&source, root.join(source.file_name().unwrap())).unwrap();
    std::fs::remove_file(root.join("release-manifest.json")).unwrap();
    rejected(root, "OfficialManifestMissing");
}
#[test]
fn undeclared_acp_never_selects_another_user_module() {
    let release = fixture();
    let root = release.path();
    let mut manifest = document(root);
    manifest["modules"][0]["name"] = "user.unknown".into();
    write(root, &manifest);
    rejected(root, "OfficialModuleMissing");
}
#[test]
fn declared_missing_artifact_is_distinct() {
    let release = fixture();
    let root = release.path();
    let manifest = document(root);
    std::fs::remove_file(root.join(manifest["modules"][0]["path"].as_str().unwrap())).unwrap();
    rejected(root, "OfficialArtifactMissing");
}
#[test]
fn mutated_artifact_is_rejected_on_frozen_digest_before_dlopen() {
    let release = fixture();
    let root = release.path();
    let manifest = document(root);
    let path = root.join(manifest["modules"][0]["path"].as_str().unwrap());
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[0] ^= 1;
    std::fs::write(path, bytes).unwrap();
    rejected(root, "冻结映像与配置声明摘要不一致");
}
