//! 子进程隔离 HOME/XDG，保证 CLI 验收不会读到运行测试者的配置或指令。
use std::{fs, path::Path, process::Command};
fn command(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_next-agents"));
    command
        .env_clear()
        .env("HOME", root.join("home"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .current_dir(root.join("project"));
    command
}
fn fixture() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir_all(root.path().join("project/.git")).unwrap();
    fs::create_dir_all(root.path().join("config/next-agents")).unwrap();
    root
}
#[test]
fn source_cli_is_redacted_and_project_trust_is_explicit() {
    let root = fixture();
    let project = root.path().join("project");
    fs::create_dir_all(project.join(".next-agents")).unwrap();
    fs::write(project.join("AGENTS.md"), "PROJECT_BODY_NEVER_IN_INVENTORY").unwrap();
    fs::write(project.join(".next-agents/config.json"), "{\"typo\":true}").unwrap();
    let output = command(root.path())
        .args(["--config-sources", "--instruction-sources"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("untrusted"));
    assert!(!stdout.contains("PROJECT_BODY_NEVER_IN_INVENTORY"));
    assert!(!root.path().join("state").exists());
    let output = command(root.path())
        .args(["--config-sources", "--trust-project"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("InvalidConfig"));
}
#[test]
fn cli_config_wins_environment_and_explicit_files_skip_bad_implicit_files() {
    let root = fixture();
    fs::write(
        root.path().join("config/next-agents/config.json"),
        "bad implicit JSON",
    )
    .unwrap();
    let valid = root.path().join("valid.json");
    fs::write(
        &valid,
        serde_json::to_string(&next_agent::Config::demo()).unwrap(),
    )
    .unwrap();
    let output = command(root.path())
        .env("NEXT_AGENTS_CONFIG", root.path().join("missing.json"))
        .args(["--config", valid.to_str().unwrap(), "--config-sources"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("valid.json"));
    assert!(!stdout.contains("bad implicit"));
    assert!(!stdout.contains("missing.json"));
    let output = command(root.path())
        .env("NEXT_AGENTS_CONFIG", &valid)
        .arg("--config-sources")
        .output()
        .unwrap();
    assert!(output.status.success());
}
#[test]
fn removed_demo_option_is_rejected_before_automatic_configuration() {
    let root = fixture();
    fs::write(
        root.path().join("config/next-agents/config.json"),
        "bad automatic JSON",
    )
    .unwrap();
    let output = command(root.path())
        .args(["--demo", "--config-sources"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unknown option --demo"));
}

#[test]
fn bare_relative_explicit_config_uses_launch_directory() {
    let root = fixture();
    fs::write(
        root.path().join("project/standalone.json"),
        serde_json::to_string(&next_agent::Config::demo()).unwrap(),
    )
    .unwrap();
    let output = command(root.path())
        .args(["--config", "standalone.json", "--config-sources"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("standalone.json"));
}
