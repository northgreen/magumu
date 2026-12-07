//! Pull 结果、取消回收及协议畸形的本地生产路径验收。
use super::*;
use crate::ToolSpec;
use serde_json::json;
use std::time::Duration;
use std::{future::Future, path::Path};
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "linux")]
#[path = "accounting_tests.rs"]
mod accounting_tests;

async fn deadline<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(4), future)
        .await
        .expect("LSP followup deadline")
}
async fn local_case(future: impl Future<Output = ()>) {
    deadline(tokio::task::LocalSet::new().run_until(future)).await;
}
struct Fixture {
    root: tempfile::TempDir,
    application: crate::Application,
    tools: Tools,
    runtime: Option<Runtime>,
    progress: tokio::sync::mpsc::Sender<String>,
    _received: tokio::sync::mpsc::Receiver<String>,
}
impl Fixture {
    async fn new(mode: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        tokio::fs::write(root.path().join("main.c"), "missing")
            .await
            .unwrap();
        tokio::fs::write(root.path().join("mode"), mode)
            .await
            .unwrap();
        let application = crate::Application::new();
        deadline(application.start()).await.unwrap();
        tests::install_factory(&application, root.path()).await;
        let tools = Tools::in_application(application.clone());
        let settings = Settings {
            servers: vec![Server {
                name: "fixture".into(),
                language: "c".into(),
                workspace: root.path().into(),
                program: "python3".into(),
                args: vec![
                    concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/src/lsp/fake_server.py"
                    )
                    .into(),
                    root.path().join("mode").to_str().unwrap().into(),
                    root.path().join("events").to_str().unwrap().into(),
                ],
                timeout_ms: 1500,
            }],
        };
        let runtime =
            Some(install(&application, &tools, settings, true).unwrap());
        let (progress, received) = tokio::sync::mpsc::channel(32);
        Self {
            root,
            application,
            tools,
            runtime,
            progress,
            _received: received,
        }
    }
    fn context(&self, cancel: CancellationToken) -> ToolContext {
        ToolContext {
            subject: crate::ExecutionSubject::ConversationTurn(1),
            agent: 1,
            task: 1,
            run: 1,
            workspace: self.root.path().into(),
            cancel,
            progress: self.progress.clone(),
        }
    }
    fn spec(&self, name: &str) -> ToolSpec {
        self.tools
            .snapshot()
            .into_iter()
            .find(|spec| spec.name == name)
            .unwrap()
    }
    async fn call(&self, name: &str) -> Result<Value> {
        deadline(self.tools.execute(
            &self.spec(name),
            self.context(CancellationToken::new()),
            arguments(),
        ))
        .await
    }
    async fn events(&self) -> Vec<Value> {
        tokio::fs::read_to_string(self.root.path().join("events"))
            .await
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }
    async fn mode(&self, mode: &str) {
        tokio::fs::write(self.root.path().join("mode"), mode)
            .await
            .unwrap();
    }
    async fn close(mut self) {
        deadline(self.runtime.take().unwrap().close())
            .await
            .unwrap();
        deadline(self.application.shutdown()).await.unwrap();
    }
}
fn arguments() -> Value {
    json!({"server":"fixture", "path":"main.c", "line":0,"character":0})
}
async fn wait_request(path: &Path, method: &str) -> u32 {
    deadline(async {
        loop {
            let events =
                tokio::fs::read_to_string(path).await.unwrap_or_default();
            for line in events.lines() {
                let event: Value = serde_json::from_str(line).unwrap();
                if event["method"] == method {
                    return event["pid"].as_u64().unwrap() as u32;
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
}
#[cfg(unix)]
fn assert_reaped(pid: u32) {
    assert_eq!(
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), None),
        Err(nix::errno::Errno::ESRCH),
        "server {pid} must be reaped"
    );
}

#[tokio::test]
async fn lsp_followup_pull_result_id_and_unchanged() {
    local_case(async {
        let fixture = Fixture::new("pull").await;
        let first = fixture.call("lsp.diagnostics").await.unwrap();
        assert_eq!(first["result"][0]["message"], "missing");
        let unchanged = fixture.call("lsp.diagnostics").await.unwrap();
        assert_eq!(first, unchanged);
        tokio::fs::write(fixture.root.path().join("main.c"), "main")
            .await
            .unwrap();
        let changed = fixture.call("lsp.diagnostics").await.unwrap();
        assert_eq!(changed["result"], json!([]));
        assert_ne!(first["sha256"], changed["sha256"]);
        let empty_unchanged = fixture.call("lsp.diagnostics").await.unwrap();
        assert_eq!(changed, empty_unchanged);
        let events = fixture.events().await;
        let params = events
            .iter()
            .filter(|event| event["method"] == "textDocument/diagnostic")
            .map(|event| &event["params"])
            .collect::<Vec<_>>();
        assert_eq!(params.len(), 4);
        assert!(params[0].get("previousResultId").is_none());
        for (index, param) in params.iter().enumerate().skip(1) {
            assert_eq!(param["previousResultId"], format!("report-{index}"));
            assert_eq!(param["identifier"], "fixture");
        }
        fixture.close().await;
        let orphan = Fixture::new("unchanged_first").await;
        assert_eq!(
            orphan.call("lsp.diagnostics").await,
            Err(Error::Lsp(Failure::Protocol))
        );
        orphan.close().await;
    })
    .await;
}

#[cfg(unix)]
#[tokio::test]
async fn lsp_followup_cancel_reaps_and_rebuilds_server() {
    local_case(async {
        let fixture = Fixture::new("cancel").await;
        assert!(fixture.call("lsp.diagnostics").await.is_ok());
        let first_pid =
            fixture.events().await[0]["pid"].as_u64().unwrap() as u32;
        assert!(
            nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(first_pid as i32),
                None,
            )
            .is_ok(),
            "首调用结束后长期服务器须保持存活"
        );
        let cancel = CancellationToken::new();
        let tools = fixture.tools.clone();
        let mut context = fixture.context(cancel.clone());
        context.run = 2;
        let spec = fixture.spec("lsp.hover");
        let pending = tokio::task::spawn_local(async move {
            tools.execute(&spec, context, arguments()).await
        });
        let pid = wait_request(
            &fixture.root.path().join("events"),
            "textDocument/hover",
        )
        .await;
        assert_eq!(pid, first_pid, "后续Run复用同一服务器进程");
        cancel.cancel();
        assert_eq!(deadline(pending).await.unwrap(), Err(Error::Cancelled));
        assert_reaped(pid);
        // 原调用已完成真实reap；下一调用须创建新进程和新协议握手。
        assert!(
            fixture
                .events()
                .await
                .iter()
                .any(|event| event["method"] == "spawn")
        );
        fixture.mode("normal").await;
        let result = fixture.call("lsp.hover").await.unwrap();
        assert_eq!(result["result"]["contents"]["value"], "local symbol");
        let pids = fixture
            .events()
            .await
            .into_iter()
            .filter(|event| event["method"] == "spawn")
            .map(|event| event["pid"].as_u64().unwrap() as u32)
            .collect::<Vec<_>>();
        assert_eq!(pids.len(), 2);
        assert_ne!(pids[0], pids[1]);
        fixture.close().await;
        for pid in pids {
            assert_reaped(pid);
        }
    })
    .await;
}

#[cfg(unix)]
#[tokio::test]
async fn lsp_followup_malformed_frames_reap_server() {
    local_case(async {
        for (mode, failure) in [
            ("bad_header", Failure::Protocol),
            ("missing_length", Failure::Protocol),
            ("oversize", Failure::Limit),
            ("bad_json", Failure::Protocol),
        ] {
            let fixture = Fixture::new(mode).await;
            assert_eq!(
                fixture.call("lsp.hover").await,
                Err(Error::Lsp(failure))
            );
            let events = fixture.events().await;
            let pid = events[0]["pid"].as_u64().unwrap() as u32;
            assert_reaped(pid);
            fixture.mode("normal").await;
            assert!(fixture.call("lsp.hover").await.is_ok());
            let spawned = fixture
                .events()
                .await
                .into_iter()
                .filter(|event| event["method"] == "spawn")
                .map(|event| event["pid"].as_u64().unwrap() as u32)
                .collect::<Vec<_>>();
            assert_eq!(spawned.len(), 2);
            assert_ne!(spawned[0], spawned[1]);
            fixture.close().await;
            for pid in spawned {
                assert_reaped(pid);
            }
        }
    })
    .await;
}

#[tokio::test]
async fn lsp_followup_close_rejects_waiting_old_tool() {
    local_case(async {
        let mut fixture = Fixture::new("normal").await;
        let server = fixture.runtime.as_ref().unwrap().state.clone();
        let held = server.session.lock().await;
        let tools = fixture.tools.clone();
        let mut context = fixture.context(CancellationToken::new());
        let (progress, mut received) = tokio::sync::mpsc::channel(8);
        context.progress = progress;
        let spec = fixture.spec("lsp.hover");
        let pending = tokio::task::spawn_local(async move {
            tools.execute(&spec, context, arguments()).await
        });
        assert!(deadline(received.recv()).await.unwrap().contains("waiting"));
        let runtime = fixture.runtime.take().unwrap();
        let close = tokio::task::spawn_local(runtime.close());
        deadline(async {
            while !server.retired.get() {
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert!(
            !close.is_finished(),
            "close waits for the held session lock"
        );
        drop(held);
        assert_eq!(
            deadline(pending).await.unwrap(),
            Err(Error::Lsp(Failure::Retired))
        );
        deadline(close).await.unwrap().unwrap();
        assert!(server.session.lock().await.is_none());
        assert!(
            fixture.events().await.is_empty(),
            "retired tool must never spawn"
        );
        deadline(fixture.application.shutdown()).await.unwrap();
    })
    .await;
}
