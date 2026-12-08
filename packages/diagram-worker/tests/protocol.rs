//! 只使用Cargo为本包构建的真实worker，不接受邻接旧二进制作为协议证据
#![cfg(unix)]
use std::io::Write;
use std::process::{Command, Stdio};

fn worker(input: &[u8]) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_magumu-diagram-worker"))
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn cargo_worker_renders_cjk_over_versioned_protocol() {
    let output =
        worker("NEXT-DIAGRAM/1\nmindmap\n root((中文))\n  branch".as_bytes());
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.starts_with("NEXT-DIAGRAM/1\nOK\n"), "{text}");
    assert!(text.contains("中文"), "{text}");
    assert!(text.contains("branch"), "{text}");
}

#[test]
fn cargo_worker_rejects_wrong_protocol_and_invalid_utf8() {
    for input in [
        b"NEXT-DIAGRAM/0\nflowchart LR\n A-->B".as_slice(),
        b"NEXT-DIAGRAM/1\n\xff",
    ] {
        let output = worker(input);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn cargo_worker_reports_syntax_failure_without_partial_grid() {
    let output =
        worker(b"NEXT-DIAGRAM/1\nflowchart TD\n A-->B\n THIS IS INVALID !!!");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"NEXT-DIAGRAM/1\nERR syntax\n");
}

#[test]
fn cargo_worker_renders_wire_mapping_with_verbose_labels() {
    let source = include_str!("fixtures/wire_mapping.mmd");
    let output = worker(format!("NEXT-DIAGRAM/1\n{source}").as_bytes());
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.starts_with("NEXT-DIAGRAM/1\nOK\n"), "{text}");
    for label in [
        "composition_compat",
        "composition_native",
        "Capability",
        "payload",
    ] {
        assert!(text.contains(label), "missing {label}: {text}");
    }
}
