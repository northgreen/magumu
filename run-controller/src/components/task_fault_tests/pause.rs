//! Pause 已接受、旧 Run 尚未排空时的迟到完成与恢复。
use super::*;

#[tokio::test]
async fn pause_first_rejects_completion_and_recovery_stays_quiet() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let fixture = Fixture::new(root.path(), false).await;
            let before = fixture.client.durable_snapshot().await.unwrap();
            let task = fixture.task;
            let owner = fixture.owner;
            let execution = &before.tasks[&task];
            let run = *execution.attempts.last().unwrap();
            fixture
                .client
                .command(Command::Pause {
                    task,
                    revision: execution.revision,
                })
                .await
                .unwrap();
            assert!(matches!(
                complete(&fixture.client, owner, task, run, execution.lease)
                    .await,
                Err(Error::TaskCompletionRejected(
                    TaskCompletionRejection::Cancelled
                ))
            ));
            let paused = fixture.client.durable_snapshot().await.unwrap();
            assert_eq!(paused.tasks[&task].state, TaskState::Pausing);
            assert!(paused.tasks[&task].completion.is_none());
            assert!(paused.task_metadata(task).unwrap().paused);
            assert_eq!(fixture.calls.get(), 2);
            let image = crash_image(root.path(), "pause-crash");
            fixture.release.notify_one();
            wait(&fixture.client, |s| {
                s.tasks[&task].state == TaskState::Paused
            })
            .await;
            fixture.client.durable_snapshot().await.unwrap();
            let drained_image = crash_image(root.path(), "pause-drained");
            let evidence = fixture.evidence.clone();
            fixture.close().await;

            let (client, calls, _registration) = reopen(&image).await;
            let restored = client.durable_snapshot().await.unwrap();
            assert_eq!(restored.tasks[&task].state, TaskState::Interrupted);
            assert!(restored.task_metadata(task).unwrap().paused);
            same(&restored.tasks[&task].usage, &execution.usage);
            same(&restored.tasks[&task].budget, &execution.budget);
            assert_eq!(restored.runs[&run].state, RunState::Interrupted);
            assert_eq!(restored.tools.len(), paused.tools.len());
            assert_eq!(restored.tools[0].state, paused.tools[0].state);
            assert!(
                complete(&client, owner, task, run, execution.lease)
                    .await
                    .is_err()
            );
            assert_eq!(calls.get(), 0);
            assert!(matches!(
                client
                    .command(Command::Resume {
                        task,
                        revision: restored.tasks[&task].revision,
                    })
                    .await,
                Err(Error::InvalidTransition(_))
            ));
            client.shutdown().await.unwrap();

            let (client, calls, _registration) = reopen(&drained_image).await;
            let restored = client.durable_snapshot().await.unwrap();
            assert_eq!(restored.tasks[&task].state, TaskState::Paused);
            assert_eq!(calls.get(), 0);
            client
                .command(Command::SetYolo {
                    scope: ApprovalScope::Workspace,
                    enabled: false,
                })
                .await
                .unwrap();
            client
                .command(Command::Resume {
                    task,
                    revision: restored.tasks[&task].revision,
                })
                .await
                .unwrap();
            let resumed = wait(&client, |s| {
                s.tasks[&task].state == TaskState::AwaitingReview
            })
            .await;
            assert_eq!(calls.get(), 1);
            assert_eq!(resumed.tasks[&task].usage.model_requests, 3);
            assert_eq!(resumed.tasks[&task].usage.tool_calls, 2);
            assert_eq!(resumed.tasks[&task].attempts.len(), 2);
            assert_eq!(
                resumed
                    .tools
                    .iter()
                    .filter(|record| record.name == "fault.effect")
                    .count(),
                1
            );
            assert_eq!(
                std::fs::read_to_string(root.path().join("effect")).unwrap(),
                evidence
            );
            client.shutdown().await.unwrap();
        })
        .await;
}
