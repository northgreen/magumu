//! 任务创建只发布一次，写入日志的每条检查点都已是自洽终态。
//!
//! 回归目标：`CreateTaskWithContent` 曾在内部复用 `CreateTask`，
//! 先发布再补写附件，使附件既不进事件也不进日志；`StartTask`
//! 同样先发布默认预算的未分配中间态，再覆盖成真实预算与归属。
//! 这里直接读回日志记录，确保任何一条都不含这种中间态。
use composition_compat::{ComponentValue, Effect, ExportObject, Object};
use magumu_run_controller::*;
use proptest::prelude::*;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
};

/// 每次真实存储确认后读取数据库头，保留全部发布切点。
async fn observe_records(
    application: &Application,
    path: &Path,
    records: Rc<RefCell<Vec<Snapshot>>>,
) {
    let app = application.clone();
    let path = PathBuf::from(path);
    application
        .provide(components::journal::contract(), move |owner, executor| {
            let (app, path, records) =
                (app.clone(), path.clone(), records.clone());
            Box::pin(async move {
                Object::export(
                    &executor,
                    owner,
                    components::journal::contract(),
                    move |_, _, args| {
                        let (app, path, records) =
                            (app.clone(), path.clone(), records.clone());
                        Box::pin(async move {
                            let interface = "agent.journal_storage/v3";
                            let scope = app
                                .scope(
                                    "test.publication",
                                    vec![interface.into()],
                                )
                                .await?;
                            let object = scope.require(interface).await?;
                            let output =
                                scope.call(&object, "append", args).await;
                            let closed = scope.close().await;
                            let output = output?;
                            closed?;
                            let result = Result::<()>::from_value(output)?;
                            if result.is_ok() {
                                records
                                    .borrow_mut()
                                    .push(Journal::read_latest(&path).unwrap());
                            }
                            Ok(Effect::read(result.into_value()?))
                        })
                    },
                )
            })
        })
        .await
        .unwrap();
}

/// 在当前线程运行时内执行场景，并给整组场景一个回收上限。
fn local(future: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async move {
            tokio::time::timeout(std::time::Duration::from_secs(20), future)
                .await
                .expect("任务发布场景须在 20 秒内回收");
        }));
}

/// 只回一句话就结束，用于让 `StartTask` 能通过模型就绪检查。
fn idle_model() -> Models {
    let script = VecDeque::from([Ok(vec![
        ModelEvent::Text("收到".into()),
        ModelEvent::Finished,
    ])]);
    let model = Rc::new(ScriptedModel(RefCell::new(script)));
    BTreeMap::from([("test".into(), model as Rc<dyn Model>)])
}

#[test]
fn startup_failure_is_preserved_in_readiness_and_completion() {
    local(async {
        let application = Application::new();
        application.start().await.unwrap();
        application.shutdown().await.unwrap();
        let started = start_in_application(
            application.clone(),
            AgentSettings::demo(),
            BTreeMap::new(),
            Tools::in_application(application),
            Journal::memory(),
            Snapshot::default(),
        )
        .unwrap();
        let error = started.client.wait_ready().await.unwrap_err();
        assert!(matches!(error, Error::Protocol(_)));
        assert_ne!(error, Error::Interrupted);
        let outcome = loop {
            if let Some(outcome) = started.runtime.shutdown_result() {
                break outcome;
            }
            tokio::task::yield_now().await;
        };
        assert_eq!(outcome, Err(error));
    });
}

#[test]
fn late_service_install_failures_preserve_original_errors_after_cleanup() {
    local(async {
        for (mut contract, method, stage) in [
            (
                components::inspection::contract(),
                "inspect",
                "上下文检视组件",
            ),
            (
                components::context_tools::ContextTools::contract(),
                "execute",
                "ctx组件",
            ),
        ] {
            let application = Application::new();
            application.start().await.unwrap();
            contract.methods.get_mut(method).unwrap().arguments.clear();
            application.interfaces().declare_contract(contract).unwrap();
            let started = start_in_application(
                application.clone(),
                AgentSettings::demo(),
                BTreeMap::new(),
                Tools::in_application(application.clone()),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap();
            let error = started.client.wait_ready().await.unwrap_err();
            assert!(
                matches!(&error, Error::Protocol(message) if message.contains(stage))
            );
            let outcome = loop {
                if let Some(outcome) = started.runtime.shutdown_result() {
                    break outcome;
                }
                tokio::task::yield_now().await;
            };
            assert_eq!(outcome, Err(error));
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        }
    });
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]

    /// 附件必须随创建任务的同一条检查点落盘。
    #[test]
    fn attachments_reach_the_first_checkpoint_that_has_the_task(
        title in "[a-z一-龥]{1,24}",
        note in "[a-z一-龥]{1,64}",
    ) {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("journal.jsonl");
        let blocks = vec![ContentBlock::Text { text: note.clone() }];
        let records = Rc::new(RefCell::new(Vec::new()));
        local({
            let path = path.clone();
            let title = title.clone();
            let blocks = blocks.clone();
            let records = records.clone();
            async move {
                let application = Application::new();
                application.start().await.unwrap();
                observe_records(&application, &path, records).await;
                let (journal, snapshot) = Journal::open(&path).unwrap();
                let client = start_in_application(
                    application.clone(),
                    AgentSettings::demo(),
                    BTreeMap::new(),
                    Tools::in_application(application.clone()),
                    journal,
                    snapshot,
                )
                .unwrap().client;
                client
                    .command(Command::CreateTaskWithContent {
                        title,
                        acceptance: "验收".into(),
                        parent: None,
                        dependencies: vec![],
                        blocks,
                    })
                    .await
                    .unwrap();
                client.shutdown().await.unwrap();
                application.shutdown().await.unwrap();
            }
        });

        // 任何一条含该任务的记录都必须已经带着附件。
        let mut observed = 0_usize;
        for snapshot in records.borrow().iter() {
            for task in snapshot.tasks.values() {
                if task.title != title {
                    continue;
                }
                observed += 1;
                prop_assert_eq!(&task.blocks, &blocks);
            }
        }
        prop_assert!(observed > 0, "日志里应当出现该任务");

        // 回放后的恢复快照同样保留附件。
        let (_, recovered) = Journal::open(&path).unwrap();
        let task = recovered
            .tasks
            .values()
            .find(|task| task.title == title)
            .expect("恢复快照应当包含该任务");
        prop_assert_eq!(&task.blocks, &blocks);
    }

    /// 预算与归属必须随启动任务的同一条检查点落盘。
    #[test]
    fn start_task_never_journals_an_unassigned_default_budget(
        title in "[a-z一-龥]{1,24}",
        tool_calls in 1u64..32,
    ) {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("journal.jsonl");
        let records = Rc::new(RefCell::new(Vec::new()));
        local({
            let path = path.clone();
            let title = title.clone();
            let workspace = root.path().to_path_buf();
            let records = records.clone();
            async move {
                let application = Application::new();
                application.start().await.unwrap();
                observe_records(&application, &path, records).await;
                let (journal, snapshot) = Journal::open(&path).unwrap();
                let client = start_in_application(
                    application.clone(),
                    AgentSettings::demo(),
                    idle_model(),
                    Tools::in_application(application.clone()),
                    journal,
                    snapshot,
                )
                .unwrap().client;
                let agent = client
                    .command(Command::CreateAgent {
                        name: "主线".into(),
                        role: "implementer".into(),
                        model: "test".into(),
                        workspace,
                    })
                    .await
                    .unwrap();
                client
                    .command(Command::StartTask {
                        agent,
                        title,
                        acceptance: "验收".into(),
                        budget: TaskBudget {
                            max_tool_calls: Some(tool_calls),
                            ..Default::default()
                        },
                        blocks: vec![],
                    })
                    .await
                    .unwrap();
                client.shutdown().await.unwrap();
                application.shutdown().await.unwrap();
            }
        });

        let mut observed = 0_usize;
        for snapshot in records.borrow().iter() {
            for task in snapshot.tasks.values() {
                if task.title != title {
                    continue;
                }
                observed += 1;
                prop_assert_eq!(task.budget.max_tool_calls, Some(tool_calls));
                prop_assert!(
                    task.assigned.is_some(),
                    "启动任务不应以未分配状态进入日志",
                );
            }
        }
        prop_assert!(observed > 0, "日志里应当出现该任务");
    }
}
