//! Split 在追加前、同步后确认前、确认后排空前的文件图原子性。
use super::*;

#[tokio::test]
async fn split_crash_cuts_restore_whole_graph_and_preserve_budget() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for cut in [Cut::BeforeAppend, Cut::AfterSync] {
                split_cut(cut).await;
            }
        })
        .await;
}

async fn split_cut(cut: Cut) {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::new(root.path(), false).await;
    let task = fixture.task;
    let before = fixture.client.durable_snapshot().await.unwrap();
    let width = 2 + (fixture.evidence.len() % 3);
    fixture.gate.arm(cut);
    let client = fixture.client.clone();
    let revision = before.tasks[&task].revision;
    let pending = tokio::task::spawn_local(async move {
        client
            .command(Command::SplitTask {
                task,
                revision,
                nodes: (0..width)
                    .map(|index| TaskSplitNode {
                        title: format!("覆盖 {index}"),
                        acceptance: format!("验收 {index}"),
                        coverage: format!("整体义务 {index}"),
                        dependencies: if index == 0 { vec![] } else { vec![0] },
                        agent: None,
                    })
                    .collect(),
            })
            .await
    });
    bounded(fixture.gate.entered.notified()).await;
    assert!(!pending.is_finished(), "落盘回执屏障前禁止成功返回");
    let accepted = fixture.client.snapshot().await.unwrap();
    let children = accepted.task_metadata(task).unwrap().split_children.clone();
    assert_eq!(children.len(), width);
    assert_graph(&accepted, &before, task, &children);
    assert_eq!(fixture.calls.get(), 2);
    // 检查原始 Journal 的每个完整检查点，任何时刻只能有完整旧图或新图。
    for snapshot in disk(root.path()) {
        if !snapshot.tasks.contains_key(&task) {
            continue;
        }
        let count = snapshot
            .task_metadata(task)
            .map_or(0, |m| m.split_children.len());
        assert!(count == 0 || count == width);
        assert_eq!(snapshot.tasks.len(), 1 + count);
        if count == width {
            assert_graph(&snapshot, &before, task, &children);
        }
        if matches!(cut, Cut::BeforeAppend) {
            assert_eq!(count, 0);
        }
    }
    let image = crash_image(root.path(), "split-cut");
    fixture.gate.release.notify_one();
    pending.await.unwrap().unwrap();
    // 已确认但旧 Run 仍在排空：调度发布前崩溃同样恢复完整新图。
    let confirmed = fixture.client.durable_snapshot().await.unwrap();
    assert!(
        children
            .iter()
            .all(|id| confirmed.tasks[id].attempts.is_empty())
    );
    assert_eq!(fixture.calls.get(), 2);
    let published_image = crash_image(root.path(), "split-confirmed");
    let evidence = fixture.evidence.clone();
    fixture.close().await;

    for (path, new_graph) in [
        (image, matches!(cut, Cut::AfterSync)),
        (published_image, true),
    ] {
        let (client, calls, _registration) = reopen(&path).await;
        let restored = client.durable_snapshot().await.unwrap();
        assert_eq!(restored.tasks.len(), if new_graph { 1 + width } else { 1 });
        same(&restored.tasks[&task].usage, &before.tasks[&task].usage);
        same(&restored.tasks[&task].budget, &before.tasks[&task].budget);
        assert_eq!(restored.tasks[&task].usage.model_requests, 2);
        assert_eq!(restored.tasks[&task].usage.tool_calls, 1);
        if new_graph {
            assert_graph(&restored, &before, task, &children);
            same(restored.task_metadata(task), confirmed.task_metadata(task));
            for child in &children {
                same(
                    restored.task_metadata(*child),
                    confirmed.task_metadata(*child),
                );
                same(
                    &restored.tasks[child].dependencies,
                    &confirmed.tasks[child].dependencies,
                );
                assert!(restored.tasks[child].attempts.is_empty());
                assert_eq!(restored.tasks[child].state, TaskState::Paused);
                assert!(!restored.task_ready(*child));
            }
        } else {
            assert!(restored.task_metadata(task).unwrap().shadow.is_none());
        }
        assert_eq!(calls.get(), 0);
        assert_eq!(
            std::fs::read_to_string(root.path().join("effect")).unwrap(),
            evidence
        );
        same(&restored.tools, &before.tools);
        if new_graph {
            client
                .command(Command::SetYolo {
                    scope: ApprovalScope::Workspace,
                    enabled: false,
                })
                .await
                .unwrap();
            let first = children[0];
            client
                .command(Command::Resume {
                    task: first,
                    revision: restored.tasks[&first].revision,
                })
                .await
                .unwrap();
            let gated = client.durable_snapshot().await.unwrap();
            assert_eq!(calls.get(), 0);
            assert!(gated.tasks[&first].attempts.is_empty());
            assert!(!gated.task_ready(first));
            client
                .command(Command::Resume {
                    task,
                    revision: gated.tasks[&task].revision,
                })
                .await
                .unwrap();
            let resumed = wait(&client, |s| {
                s.tasks[&first].state == TaskState::AwaitingReview
            })
            .await;
            assert_eq!(calls.get(), 1);
            assert_eq!(resumed.tasks[&task].usage.model_requests, 3);
            assert_eq!(resumed.tasks[&task].usage.tool_calls, 2);
            assert_eq!(resumed.tasks[&first].attempts.len(), 1);
            assert!(
                children[1..]
                    .iter()
                    .all(|id| { resumed.tasks[id].attempts.is_empty() })
            );
            let second = children[1];
            client
                .command(Command::Resume {
                    task: second,
                    revision: resumed.tasks[&second].revision,
                })
                .await
                .unwrap();
            client
                .command(Command::Accept {
                    task: first,
                    revision: resumed.tasks[&first].revision,
                })
                .await
                .unwrap();
            let exhausted =
                wait(&client, |s| s.tasks[&second].state == TaskState::Failed)
                    .await;
            assert!(matches!(
                &exhausted.tasks[&second].error,
                Some(Error::TaskBudgetExceeded(
                    TaskBudgetDimension::ModelRequests
                ))
            ));
            assert_eq!(exhausted.tasks[&task].usage.model_requests, 3);
            assert_eq!(calls.get(), 1);
            assert_eq!(
                std::fs::read_to_string(root.path().join("effect")).unwrap(),
                evidence
            );
        }
        client.shutdown().await.unwrap();
    }
}

/// 以调用输入核对图结构，避免仅拿同一实现生成的两个快照互证。
fn assert_graph(snapshot: &Snapshot, before: &Snapshot, task: Id, ids: &[Id]) {
    let metadata = snapshot.task_metadata(task).unwrap();
    assert_eq!(metadata.split_children, ids);
    let shadow = metadata.shadow.as_ref().unwrap();
    let original = &before.tasks[&task];
    assert_eq!(shadow.title, original.title);
    assert_eq!(shadow.acceptance, original.acceptance);
    assert_eq!(shadow.executor, original.assigned);
    same(&shadow.budget, &original.budget);
    same(&shadow.usage, &original.usage);
    for (index, id) in ids.iter().enumerate() {
        let child = &snapshot.tasks[id];
        assert_eq!(child.parent, Some(task));
        assert_eq!(child.title, format!("覆盖 {index}"));
        assert_eq!(child.acceptance, format!("验收 {index}"));
        assert_eq!(
            child.dependencies,
            if index == 0 { vec![] } else { vec![ids[0]] }
        );
        let child_metadata = snapshot.task_metadata(*id).unwrap();
        assert_eq!(child_metadata.split_parent, Some(task));
        assert_eq!(child_metadata.coverage, format!("整体义务 {index}"));
    }
}
