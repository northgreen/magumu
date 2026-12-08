//! 隔离配置验收；只用config子命令且验证资源字段经真实Schema与解析器。
use serde_json::{Value, json};
use std::{path::Path, process::Command};

fn check(root: &Path, document: &Value) -> std::process::Output {
    std::fs::write(
        root.join("resource-config.json"),
        serde_json::to_vec(document).unwrap(),
    )
    .unwrap();
    Command::new(env!("CARGO_BIN_EXE_magumu"))
        .args(["config", "check", "--config", "resource-config.json"])
        .env_clear()
        .env("HOME", root.join("home"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .current_dir(root)
        .output()
        .unwrap()
}
#[test]
fn resources_are_strict_in_the_actual_isolated_config_command() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let valid =
        serde_json::to_value(magumu::configuration::Config::demo()).unwrap();
    let result = check(root, &valid);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    for (name, value) in [
        ("task_disk_bytes", json!(0)),
        ("task_cpu_seconds", json!(-1)),
        ("task_cpu_cores", json!(1.5)),
        ("task_concurrency", json!(null)),
        ("host_memory_bytes", json!("4GiB")),
        ("recovery_percent", json!(100)),
        ("scan_max_entries", json!(1000001)),
        ("scan_interval_ms", json!(99)),
        ("typo", json!(1)),
        ("shared_roots", json!(["relative-target"])),
    ] {
        let mut invalid = valid.clone();
        invalid["resources"][name] = value;
        let result = check(root, &invalid);
        assert!(!result.status.success(), "应拒绝/resources/{name}");
    }
    assert!(!root.join("state").exists());
    assert!(!root.join("home").exists());
}
