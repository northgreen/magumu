#![cfg(all(feature = "runtime", target_os = "linux"))]
//! 真实 LSP 回收后，首次核销失败仍须保留原 PID 和 CPU 供重试。
pub mod support;

use composition_compat::portable::ServiceRef;
use magumu_tools_provider::{
    Error,
    lsp::{Server, Settings},
    resources::Accounting,
    runtime::lsp::{self, RuntimeClient},
};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{cell::RefCell, rc::Rc, time::Duration};
use support::Environment;
use tokio::time::{Instant, timeout_at};

#[derive(Default)]
struct Ledger {
    children: Vec<u32>,
    calls: Vec<(u32, Option<u64>)>,
    finished: Vec<u32>,
}

struct Fixture {
    env: Environment,
    runtime: RuntimeClient,
    ledger: Rc<RefCell<Ledger>>,
    outside: tempfile::TempDir,
    failure: String,
    reject_registration: bool,
}

impl Fixture {
    async fn new(prefix: &str, reject_registration: bool) -> Self {
        let env = Environment::new().await;
        let outside = tempfile::tempdir().unwrap();
        let content = format!("{prefix}中文\n");
        std::fs::write(outside.path().join("outside.c"), &content).unwrap();
        std::fs::write(env.root.path().join("main.c"), &content).unwrap();
        std::fs::write(env.root.path().join("mode"), "normal").unwrap();
        let ledger = Rc::new(RefCell::new(Ledger::default()));
        let children = ledger.clone();
        let finishes = ledger.clone();
        let failure = format!("{prefix}finishfailed");
        let finish_error = failure.clone();
        let accounting = Accounting {
            child: Rc::new(move |_, pid| {
                children.borrow_mut().children.push(pid);
                Box::pin(async move {
                    if reject_registration {
                        return Ok(Err(Error::Lsp(
                            magumu_tools_provider::lsp::Failure::Spawn,
                        )));
                    }
                    Ok(Ok(()))
                })
            }),
            finish: Rc::new(move |_, record| {
                let first = {
                    let mut ledger = finishes.borrow_mut();
                    ledger.calls.push(record);
                    if ledger.calls.len() == 1 {
                        true
                    } else {
                        ledger.finished.push(record.0);
                        false
                    }
                };
                let error = finish_error.clone();
                Box::pin(async move {
                    if first {
                        return Ok(Err(Error::Io(error)));
                    }
                    Ok(Ok(()))
                })
            }),
        };
        let resources =
            ServiceRef::new(env.ctx.publish(Rc::new(accounting)).unwrap())
                .unwrap();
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
        let runtime =
            lsp::install(&env.directory, settings, true, resources).unwrap();
        let runtime = RuntimeClient::new(
            env.ctx.publish(Rc::new(runtime)).unwrap(),
            env.ctx.clone(),
        )
        .unwrap();
        Self {
            env,
            runtime,
            ledger,
            outside,
            failure,
            reject_registration,
        }
    }

    async fn verify(&self) -> Result<(), String> {
        let output = self.env.call("lsp.definition", json!({
            "server": "fixture", "path": "main.c", "line": 0, "character": 0
        })).await;
        if self.reject_registration {
            ensure(
                matches!(output, Err(Error::Io(ref message))
                if message == &self.failure),
                "登记失败后须保留核销 Io",
            )?;
        } else {
            let output =
                output.map_err(|error| format!("definition: {error:?}"))?;
            ensure(!output["result"].is_null(), "definition 须返回真实响应")?;
        }
        let children = self.ledger.borrow().children.clone();
        ensure(children.len() == 1, "须启动一个 Python 子进程")?;
        let pid = children[0];
        if !self.reject_registration {
            ensure(
                std::path::Path::new(&format!("/proc/{pid}")).exists(),
                "请求完成后原 PID 须存活",
            )?;
        }
        ensure(
            self.outside.path().join("outside.c").is_file(),
            "外部源文件须保留至关闭完成",
        )?;
        if !self.reject_registration {
            let first = self.runtime.close().await;
            ensure(
                matches!(first, Ok(Err(Error::Io(ref message)))
                if message == &self.failure),
                "首次 close 须精确返回核销 Io",
            )?;
            ensure(
                self.env.directory.snapshot().is_empty(),
                "首次 close 须先撤销工具登记",
            )?;
        }
        reaped(pid)?;
        {
            let ledger = self.ledger.borrow();
            ensure(
                ledger.calls.len() == 1 && ledger.calls[0].0 == pid,
                "首次 close 须只核销原 PID 一次",
            )?;
            ensure(ledger.finished.is_empty(), "失败核销须保持未确认")?;
        }
        let second = self.runtime.close().await;
        ensure(matches!(second, Ok(Ok(()))), "第二次 close 须成功")?;
        {
            let ledger = self.ledger.borrow();
            ensure(ledger.calls.len() == 2, "第二次 close finishcalls 须为 2")?;
            ensure(
                ledger.calls[0] == ledger.calls[1],
                "两次 finish 的 PID 和 CPU 须精确相同",
            )?;
            ensure(ledger.finished == vec![pid], "原 PID 须成功核销一次")?;
            ensure(ledger.children == children, "重试须保持原子进程登记")?;
        }
        let third = self.runtime.close().await;
        ensure(matches!(third, Ok(Ok(()))), "第三次 close 须幂等成功")?;
        ensure(
            self.ledger.borrow().calls.len() == 2,
            "幂等 close 须保持两次 finish",
        )?;
        let events =
            std::fs::read_to_string(self.env.root.path().join("events"))
                .unwrap_or_default();
        let spawns: Vec<_> = events
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|event| event["method"] == "spawn")
            .collect();
        if self.reject_registration {
            ensure(spawns.len() <= 1, "登记拒绝后至多原 Python 启动事件")
        } else {
            ensure(
                spawns.len() == 1 && spawns[0]["pid"] == json!(pid),
                "重试期间须仅有原 Python 进程",
            )
        }
    }
}

fn ensure(condition: bool, message: &str) -> Result<(), String> {
    if condition {
        return Ok(());
    }
    Err(message.into())
}

fn reaped(pid: u32) -> Result<(), String> {
    std::panic::catch_unwind(|| support::assert_reaped(pid))
        .map_err(|_| format!("进程 {pid} 须真实回收"))?;
    ensure(
        !std::path::Path::new(&format!("/proc/{pid}")).exists(),
        "原 PID 的 /proc 项须消失",
    )
}

async fn case(prefix: &str, reject_registration: bool) {
    let end = Instant::now() + Duration::from_secs(20);
    let fixture = Fixture::new(prefix, reject_registration).await;
    // 先保存验证结果，确保失败和超时也经过真实关闭及回收检查。
    let result =
        timeout_at(end - Duration::from_secs(4), fixture.verify()).await;
    let close =
        timeout_at(end - Duration::from_secs(2), fixture.runtime.close()).await;
    let children = fixture.ledger.borrow().children.clone();
    let Fixture {
        env,
        runtime,
        ledger,
        outside,
        ..
    } = fixture;
    let shutdown = timeout_at(end, env.close()).await;
    let reaped_results: Vec<_> = children.into_iter().map(reaped).collect();
    // runtime 和临时文件持续持有至所有清理尝试结束。
    drop((runtime, ledger, outside));
    assert!(matches!(close, Ok(Ok(Ok(())))), "清理 close: {close:?}");
    assert!(shutdown.is_ok(), "环境关闭超时");
    for reaped in reaped_results {
        assert_eq!(reaped, Ok(()));
    }
    assert_eq!(result.expect("每例验证须在清理预留时间内完成"), Ok(()));
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 4,
        max_shrink_iters: 0,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]
    #[test]
    fn reaped_lsp_finish_failure_retries_original_record(prefix in "[a-z]{8,16}") {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            case(&prefix, false).await;
            case(&prefix, true).await;
        }));
    }
}
