#![cfg(feature = "runtime")]
//! 真实会话丢弃后，长期Scope继续承担失败核销。
pub mod support;

use composition_compat::{
    Data,
    portable::{CallContext, ServiceRef},
};
use magumu_agent::{ExecutionId, InvocationId};
use magumu_tools_provider::{
    Error,
    capabilities::{ExecutorClient, Invocation},
    hosting::{FactoryClient, LifetimeClient, LspSession, ServerConfig},
    lsp::Server,
    resources::Accounting,
    runtime::{AttachmentStore, hosting},
};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{cell::RefCell, rc::Rc, time::Duration};
use support::{Environment, deadline};
use tokio::sync::Notify;

type FinishCalls = Rc<RefCell<Vec<(u32, Option<u64>)>>>;

fn accounting(
    env: &Environment,
    calls: FinishCalls,
    failure: String,
) -> Accounting {
    let children = env.children.clone();
    let finished = env.finished.clone();
    Accounting {
        child: Rc::new(move |_, pid| {
            children.borrow_mut().push(pid);
            Box::pin(async { Ok(Ok(())) })
        }),
        finish: Rc::new(move |_, terminal| {
            let first = calls.borrow().is_empty();
            calls.borrow_mut().push(terminal);
            let result = if first {
                Err(Error::Io(failure.clone()))
            } else {
                finished.borrow_mut().push(terminal.0);
                Ok(())
            };
            Box::pin(async move { Ok(result) })
        }),
    }
}

fn server(
    env: &Environment,
    outside: &tempfile::TempDir,
    prefix: &str,
) -> Server {
    Server {
        name: prefix.into(),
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
    }
}

fn explain(error: impl std::fmt::Debug) -> String {
    format!("{error:?}")
}

struct Observation {
    pid: u32,
    first_close: composition_compat::Result<magumu_tools_provider::Result<()>>,
    first_calls: Vec<(u32, Option<u64>)>,
    first_finished: Vec<u32>,
    reaped_before_owner: bool,
    event_pids: Vec<u32>,
}

async fn open_session(
    env: &Environment,
    ctx: &CallContext,
    custom: Accounting,
    outside: &tempfile::TempDir,
    attachments: &tempfile::TempDir,
    prefix: &str,
) -> Result<(FactoryClient, LspSession), String> {
    // 核销能力属于长期Scope，清理调用须使用真实清理上下文。
    let custom =
        ServiceRef::new(ctx.publish(Rc::new(custom)).map_err(explain)?)
            .map_err(explain)?;
    let source = hosting::factory(
        env.application.clone(),
        AttachmentStore::new(attachments.path().into()),
    )
    .map_err(explain)?;
    let factory = FactoryClient::new(
        env.ctx.publish(Rc::new(source)).map_err(explain)?,
        env.ctx.clone(),
    )
    .map_err(explain)?
    .in_context(ctx.clone());
    let session = factory
        .lsp(
            vec![ServerConfig::from(server(env, outside, prefix))],
            true,
            custom,
        )
        .await
        .map_err(explain)?
        .map_err(explain)?;
    {
        let binding = session
            .bindings
            .iter()
            .find(|binding| binding.spec.name == "lsp.definition")
            .ok_or_else(|| "缺少lsp.definition绑定".to_owned())?;
        let executor =
            ExecutorClient::new(binding.executor.object.clone(), ctx.clone())
                .map_err(explain)?;
        let invocation = Invocation {
            execution: ExecutionId(format!("{prefix}-execution")),
            invocation: InvocationId(format!("{prefix}-definition")),
            name: binding.spec.name.clone(),
            generation: binding.spec.generation,
            arguments: Data::from_json(json!({
                "server": prefix, "path": "main.c", "line": 0, "character": 1,
            }))
            .map_err(explain)?,
        };
        executor
            .execute(invocation, env.capabilities.clone())
            .await
            .map_err(explain)?
            .map_err(explain)?;
    }
    Ok((factory, session))
}

async fn observe(
    env: &Environment,
    ctx: &CallContext,
    calls: &FinishCalls,
    outside: &tempfile::TempDir,
    attachments: &tempfile::TempDir,
    prefix: &str,
    failure: &str,
) -> Result<Observation, String> {
    let custom = accounting(env, calls.clone(), failure.into());
    let (factory, session) =
        open_session(env, ctx, custom, outside, attachments, prefix).await?;
    let children = env.children.borrow().clone();
    if children.len() != 1 || !calls.borrow().is_empty() {
        return Err(format!(
            "启动登记={children:?}, 核销次数={}",
            calls.borrow().len()
        ));
    }
    let pid = children[0];
    let events = std::fs::read_to_string(env.root.path().join("events"))
        .map_err(explain)?;
    let mut event_pids = Vec::new();
    for line in events.lines() {
        let event: Value = serde_json::from_str(line).map_err(explain)?;
        if let Some(pid) = event["pid"].as_u64() {
            let pid = u32::try_from(pid).map_err(explain)?;
            if !event_pids.contains(&pid) {
                event_pids.push(pid);
            }
        }
    }
    let lifetime =
        LifetimeClient::new(session.lifetime.object.clone(), ctx.clone())
            .map_err(explain)?;
    let first_close = lifetime.close().await;
    #[cfg(unix)]
    let reaped_before_owner =
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), None)
            == Err(nix::errno::Errno::ESRCH);
    #[cfg(not(unix))]
    let reaped_before_owner = true;
    let observation = Observation {
        pid,
        first_close,
        first_calls: calls.borrow().clone(),
        first_finished: env.finished.borrow().clone(),
        reaped_before_owner,
        event_pids,
    };
    // 丢弃所有会话观察者；接下来的重试只能由Scope回执触发。
    drop(lifetime);
    drop(session);
    drop(factory);
    Ok(observation)
}

struct ReleaseOnDrop(Rc<Notify>);
impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.notify_one();
    }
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
    fn dropped_session_keeps_failed_finish_owned_by_long_scope(
        prefix in "[a-z]{1,16}", body in "[a-z]{1,32}",
    ) {
        local(async {
            let env = Environment::new().await;
            let owner = env.application.scope("lsp.owner.test", vec![])
                .await.unwrap();
            let ctx = CallContext::local(
                owner.context(), owner.context(), env.application.executor(),
            );
            let outside = tempfile::tempdir().unwrap();
            let attachments = tempfile::tempdir().unwrap();
            let calls: FinishCalls = Rc::new(RefCell::new(Vec::new()));
            let failure = format!("{prefix}-error");
            // 在启动进程前完成文件准备。
            let prepared = (|| -> std::io::Result<()> {
                std::fs::write(env.root.path().join("main.c"), &body)?;
                std::fs::write(outside.path().join("outside.c"), &body)?;
                std::fs::write(env.root.path().join("mode"), "normal")
            })();
            let result = match prepared {
                Ok(()) => deadline(tokio::time::timeout(
                    Duration::from_secs(6),
                    observe(&env, &ctx, &calls, &outside, &attachments,
                        &prefix, &failure),
                )).await.map_err(explain).and_then(|result| result),
                Err(error) => Err(explain(error)),
            };
            let owner_close = tokio::time::timeout(
                Duration::from_secs(20), owner.close(),
            ).await;
            let after_owner = calls.borrow().clone();
            let finished = env.finished.borrow().clone();
            let children = env.children.borrow().clone();
            drop(ctx);
            let after_context = calls.borrow().clone();
            // 先收集结果并关闭父级，再执行断言以免失败遗留资源。
            let application = env.application.clone();
            env.close().await;
            assert_eq!(application.executor().live_endpoints(), 0);
            assert!(matches!(owner_close, Ok(Ok(()))),
                "Scope关闭={owner_close:?}, 核销次数={}", after_owner.len());
            let observed = result.unwrap_or_else(|error| panic!(
                "观测失败={error}, 核销次数={}", after_owner.len()));
            assert_eq!(observed.first_close, Ok(Err(Error::Io(failure))));
            assert!(observed.reaped_before_owner);
            #[cfg(unix)]
            support::assert_reaped(observed.pid);
            assert_eq!(observed.event_pids, vec![observed.pid]);
            assert_eq!(observed.first_calls.len(), 1);
            assert!(observed.first_finished.is_empty());
            assert_eq!(after_owner.len(), 2, "核销次数={}", after_owner.len());
            assert_eq!(after_owner[0], observed.first_calls[0]);
            assert_eq!(after_owner[1], after_owner[0]);
            assert_eq!(after_owner[0].0, observed.pid);
            assert_eq!(finished, vec![observed.pid]);
            assert_eq!(children, vec![observed.pid]);
            assert_eq!(after_context, after_owner);
        });
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2))]
    #[test]
    fn cancelled_close_observer_keeps_finish_owned_by_long_scope(
        prefix in "[a-z]{1,16}", body in "[a-z]{1,32}",
    ) {
        local(async {
            let env = Environment::new().await;
            let owner = env.application.scope("lsp.cancel.owner", vec![])
                .await.unwrap();
            let ctx = CallContext::local(
                owner.context(), owner.context(), env.application.executor(),
            );
            let outside = tempfile::tempdir().unwrap();
            let attachments = tempfile::tempdir().unwrap();
            let calls: FinishCalls = Rc::new(RefCell::new(Vec::new()));
            let entered = Rc::new(Notify::new());
            let release = Rc::new(Notify::new());
            let release_guard = ReleaseOnDrop(release.clone());
            let mut custom = accounting(&env, calls.clone(), String::new());
            let (recorded, finished) = (calls.clone(), env.finished.clone());
            let (arrival, gate) = (entered.clone(), release.clone());
            custom.finish = Rc::new(move |_, terminal| {
                let first = recorded.borrow().is_empty();
                recorded.borrow_mut().push(terminal);
                let (arrival, gate, finished) =
                    (arrival.clone(), gate.clone(), finished.clone());
                Box::pin(async move {
                    if first {
                        arrival.notify_one();
                        gate.notified().await;
                    }
                    finished.borrow_mut().push(terminal.0);
                    Ok(Ok(()))
                })
            });
            let result = tokio::time::timeout(Duration::from_secs(6), async {
                std::fs::write(env.root.path().join("main.c"), &body)
                    .map_err(explain)?;
                std::fs::write(outside.path().join("outside.c"), &body)
                    .map_err(explain)?;
                std::fs::write(env.root.path().join("mode"), "normal")
                    .map_err(explain)?;
                let (factory, session) = open_session(
                    &env, &ctx, custom, &outside, &attachments, &prefix,
                ).await?;
                let lifetime = LifetimeClient::new(
                    session.lifetime.object.clone(), ctx.clone(),
                ).map_err(explain)?;
                let task = tokio::task::spawn_local(async move {
                    lifetime.close().await
                });
                entered.notified().await;
                let pid = calls.borrow()[0].0;
                #[cfg(unix)]
                let reaped = nix::sys::signal::kill(
                    nix::unistd::Pid::from_raw(pid as i32), None,
                ) == Err(nix::errno::Errno::ESRCH);
                #[cfg(not(unix))]
                let reaped = { let _ = pid; true };
                task.abort();
                let cancelled = task.await
                    .is_err_and(|error| error.is_cancelled());
                drop(session);
                drop(factory);
                Ok::<_, String>((cancelled, reaped))
            }).await.map_err(explain).and_then(|result| result);
            let before_owner = calls.borrow().clone();
            let before_finished = env.finished.borrow().clone();
            let started = Rc::new(Notify::new());
            let start = started.clone();
            let mut close_task = tokio::task::spawn_local(async move {
                start.notify_one();
                owner.close().await
            });
            let started_result = tokio::time::timeout(
                Duration::from_secs(6), started.notified(),
            ).await;
            tokio::task::yield_now().await;
            let pending = !close_task.is_finished();
            let still_blocked = calls.borrow().len() == 1
                && env.finished.borrow().is_empty();
            release.notify_one();
            let owner_close = tokio::time::timeout(
                Duration::from_secs(20), &mut close_task,
            ).await;
            let after_owner = calls.borrow().clone();
            let finished = env.finished.borrow().clone();
            let children = env.children.borrow().clone();
            drop(ctx);
            drop(release_guard);
            let application = env.application.clone();
            env.close().await;
            assert_eq!(application.executor().live_endpoints(), 0);
            assert!(matches!(owner_close, Ok(Ok(Ok(())))), "{owner_close:?}");
            assert_eq!(result, Ok((true, true)));
            assert!(started_result.is_ok());
            assert!(pending && still_blocked);
            assert_eq!(before_owner.len(), 1);
            assert!(before_finished.is_empty());
            assert_eq!(after_owner, before_owner);
            let pid = after_owner[0].0;
            assert_eq!(finished, vec![pid]);
            assert_eq!(children, vec![pid]);
            #[cfg(unix)]
            support::assert_reaped(pid);
        });
    }
}
