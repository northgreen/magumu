#![cfg(feature = "runtime")]
//! 本地真实LSP进程：版本、诊断缓存、路径、取消、超时及回收。
pub mod support;
use magumu_tools_provider::runtime::lsp::{self, RuntimeClient};
use magumu_tools_provider::{
    Error, FileFailure,
    lsp::{Failure, Server, Settings},
};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{path::Path, rc::Rc};
use support::{Environment, deadline};

struct Fixture {
    env: Environment,
    runtime: RuntimeClient,
    outside: tempfile::TempDir,
}
impl Fixture {
    async fn new(mode: &str, content: &str) -> Self {
        let env = Environment::new().await;
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("outside.c"), content).unwrap();
        std::fs::write(env.root.path().join("main.c"), content).unwrap();
        std::fs::write(env.root.path().join("mode"), mode).unwrap();
        let settings = Settings {
            servers: vec![Server {
                name: "fixture".into(),
                workspace: env.root.path().into(),
                language: "c".into(),
                program: "python3".into(),
                args: vec![
                    concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/tests/fixtures/lsp_server.py"
                    )
                    .into(),
                    env.root.path().join("mode").to_string_lossy().into_owned(),
                    env.root
                        .path()
                        .join("events")
                        .to_string_lossy()
                        .into_owned(),
                    outside
                        .path()
                        .join("outside.c")
                        .to_string_lossy()
                        .into_owned(),
                ],
                timeout_ms: 500,
            }],
        };
        let runtime = lsp::install(
            &env.directory,
            settings,
            true,
            env.capabilities.resources.clone(),
        )
        .unwrap();
        let runtime = RuntimeClient::new(
            env.ctx.publish(Rc::new(runtime)).unwrap(),
            env.ctx.clone(),
        )
        .unwrap();
        Self {
            env,
            runtime,
            outside,
        }
    }
    async fn call(&self, name: &str) -> magumu_tools_provider::Result<Value> {
        deadline(self.env.call(name, arguments())).await
    }
    async fn events(&self) -> Vec<Value> {
        std::fs::read_to_string(self.env.root.path().join("events"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }
    async fn close(self) {
        deadline(self.runtime.close()).await.unwrap().unwrap();
        assert!(self.env.directory.snapshot().is_empty());
        assert_eq!(*self.env.children.borrow(), *self.env.finished.borrow());
        #[cfg(unix)]
        for pid in self.env.children.borrow().iter() {
            support::assert_reaped(*pid);
        }
        self.env.close().await;
    }
}
fn arguments() -> Value {
    json!({"server":"fixture", "path":"main.c", "line":0,"character":0})
}
async fn wait_request(path: &Path, method: &str) -> u32 {
    deadline(async {
        loop {
            let text =
                tokio::fs::read_to_string(path).await.unwrap_or_default();
            for line in text.lines() {
                if let Ok(event) = serde_json::from_str::<Value>(line)
                    && event["method"] == method
                {
                    return event["pid"].as_u64().unwrap() as u32;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
}
fn local(future: impl std::future::Future<Output = ()>) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(tokio::task::LocalSet::new().run_until(future));
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(4))]
    #[test]
    fn empty_settings_stay_idle_and_trust_gates_registration(
        name in "[a-z]{1,16}",
    ) {
        local(async {
            let env = Environment::new().await;
            let idle = lsp::install(&env.directory, Settings::default(), false,
                env.capabilities.resources.clone()).unwrap();
            let idle = RuntimeClient::new(env.ctx.publish(Rc::new(idle))
                .unwrap(), env.ctx.clone()).unwrap();
            assert!(env.directory.snapshot().is_empty());
            assert!(env.children.borrow().is_empty());
            let settings = Settings { servers: vec![Server {
                name, workspace: env.root.path().into(), language: "c".into(),
                program: "python3".into(), args: vec![], timeout_ms: 100,
            }] };
            assert!(matches!(lsp::install(&env.directory, settings, false,
                env.capabilities.resources.clone()),
                Err(Error::PermissionDenied(_))));
            assert!(env.directory.snapshot().is_empty());
            idle.close().await.unwrap().unwrap();
            env.close().await;
        });
    }
    #[test]
    fn saved_versions_push_and_pull_follow_actual_disk(
        suffix in "[a-z]{1,16}",
    ) {
        local(async {
            for mode in ["normal", "pull", "incremental"] {
                let fixture = Fixture::new(mode,
                    &format!("missing_{suffix}\na😀z\n")).await;
                let first = fixture.call("lsp.diagnostics").await.unwrap();
                assert_eq!(first["result"][0]["message"], "missing");
                let unchanged = fixture.call("lsp.diagnostics").await.unwrap();
                assert_eq!(first, unchanged);
                let split = fixture.env.call("lsp.hover", json!({
                    "server":"fixture", "path":"main.c",
                    "line":1, "character":2
                })).await;
                assert!(matches!(split, Err(Error::InvalidArguments(_))));
                // 错误关闭连接后重新打开，同一磁盘内容仍可查询。
                let scalar = fixture.env.call("lsp.hover", json!({
                    "server":"fixture", "path":"main.c",
                    "line":1, "character":3
                })).await.unwrap();
                assert_eq!(scalar["position_encoding"], "utf-16");
                let before = fixture.call("lsp.diagnostics").await.unwrap();
                std::fs::write(fixture.env.root.path().join("main.c"),
                    format!("main_{suffix}\n")).unwrap();
                let changed = fixture.call("lsp.diagnostics").await.unwrap();
                assert_eq!(changed["result"], json!([]));
                assert_ne!(before["sha256"], changed["sha256"]);
                assert!(changed["version"].as_u64().unwrap()
                    > before["version"].as_u64().unwrap());
                for name in ["lsp.hover", "lsp.definition", "lsp.references",
                    "lsp.symbols"]
                {
                    let output = fixture.call(name).await.unwrap();
                    assert!(!output["result"].is_null());
                }
                let events = fixture.events().await;
                if mode == "pull" {
                    assert!(events.iter().any(|event| {
                        event["params"]["previousResultId"].is_string()
                    }));
                }
                if mode == "incremental" {
                    assert!(events.iter().any(|event| {
                        event["method"] == "textDocument/didChange"
                            && event["params"]["contentChanges"][0]["range"]
                                .is_object()
                    }));
                }
                fixture.close().await;
            }
        });
    }
    #[test]
    fn malformed_protocols_and_remote_errors_reap(content in "[a-z]{1,30}") {
        local(async {
            for (mode, expected) in [
                ("bad_header", Failure::Protocol),
                ("missing_length", Failure::Protocol),
                ("duplicate_length", Failure::Protocol),
                ("oversize", Failure::Limit),
                ("bad_json", Failure::Protocol),
                ("wrong_encoding", Failure::Encoding),
                ("crash", Failure::Crashed),
                ("cancel", Failure::Timeout),
                ("unchanged_first", Failure::Protocol),
            ] {
                let fixture = Fixture::new(mode, &content).await;
                let name = if mode == "unchanged_first" {
                    "lsp.diagnostics"
                } else { "lsp.hover" };
                assert_eq!(fixture.call(name).await,
                    Err(Error::Lsp(expected)));
                assert_eq!(*fixture.env.children.borrow(),
                    *fixture.env.finished.borrow());
                #[cfg(unix)]
                for pid in fixture.env.children.borrow().iter() {
                    support::assert_reaped(*pid);
                }
                fixture.close().await;
            }
        });
    }
    #[test]
    fn returned_uris_and_source_versions_are_rechecked(
        content in "[a-z]{1,20}",
    ) {
        local(async {
            let fixture = Fixture::new("outside", &content).await;
            assert!(fixture.outside.path().is_dir());
            assert!(matches!(fixture.call("lsp.definition").await,
                Err(Error::FileAccess {
                    reason: FileFailure::OutsideWorkspace, ..
                })));
            fixture.close().await;
            let fixture = Fixture::new("source_change", &content).await;
            assert!(matches!(fixture.call("lsp.hover").await,
                Err(Error::SourceChanged { .. })));
            fixture.close().await;
        });
    }
    #[test]
    fn cancellation_reaps_initialize_and_query_then_allows_reconnect(
        content in "[a-z]{1,20}",
    ) {
        local(async {
            for (mode, method) in [("cancel_initialize", "initialize"),
                ("cancel", "textDocument/hover")]
            {
                let fixture = Fixture::new(mode, &content).await;
                let (pending, signal) = fixture.env.cancelled_call(
                    "lsp.hover", arguments()).await;
                let pid = wait_request(&fixture.env.root.path().join("events"),
                    method).await;
                signal.cancel.cancel();
                let result = deadline(pending).await.unwrap();
                assert_eq!(result, Err(Error::Cancelled));
                #[cfg(unix)]
                support::assert_reaped(pid);
                std::fs::write(fixture.env.root.path().join("mode"),
                    "normal").unwrap();
                assert_eq!(fixture.call("lsp.hover").await.unwrap()
                    ["result"]["contents"]["value"], "local symbol");
                assert_eq!(fixture.env.children.borrow().len(), 2);
                fixture.close().await;
            }
        });
    }
}
