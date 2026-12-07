//! 结论已持久确认、reviewer 原 Run 尚在排空时的恢复与旧租约拒绝。
use super::*;

async fn verdict(
    client: &Client,
    agent: Id,
    task: Id,
    run: Id,
    lease: u64,
) -> Result<TaskCompletion> {
    let (reply, response) = tokio::sync::oneshot::channel();
    client
        .tx
        .send(crate::coordinator::Input::TaskExit {
            agent,
            task,
            run,
            lease,
            action: TaskExit::Review(ReviewVerdict {
                accepted: true,
                reason: format!("实际成果 {task}/{lease}"),
            }),
            reply,
        })
        .await
        .unwrap();
    bounded(response).await.unwrap()
}

#[tokio::test]
async fn review_receipt_crash_preserves_evidence_and_rejects_old_reviewer() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let fixture = Fixture::new(root.path(), true).await;
            let task = fixture.task;
            let before = fixture.client.durable_snapshot().await.unwrap();
            let review =
                before.task_metadata(task).unwrap().review_task.unwrap();
            let execution = &before.tasks[&review];
            let reviewer = execution.assigned.unwrap();
            let run = *execution.attempts.last().unwrap();
            assert_ne!(reviewer, fixture.owner);
            verdict(&fixture.client, reviewer, review, run, execution.lease)
                .await
                .unwrap();
            let receipt = fixture.client.durable_snapshot().await.unwrap();
            assert_eq!(receipt.tasks[&task].state, TaskState::AwaitingReview);
            assert!(receipt.task_metadata(task).unwrap().reviews.is_empty());
            assert!(receipt.task_metadata(review).unwrap().verdict.is_some());
            assert!(receipt.tasks[&task].completion.is_some());
            assert!(receipt.tasks[&review].completion.is_some());
            assert_eq!(receipt.tasks[&review].state, TaskState::Running);
            assert_eq!(receipt.tasks[&task].usage.model_requests, 3);
            assert_eq!(receipt.tasks[&task].usage.tool_calls, 2);
            let image = crash_image(root.path(), "review-receipt");
            let evidence = fixture.evidence.clone();
            fixture.close().await;

            let (client, calls, _registration) = reopen(&image).await;
            let restored = client.durable_snapshot().await.unwrap();
            assert_eq!(restored.tasks[&review].state, TaskState::Interrupted);
            assert_eq!(restored.runs[&run].state, RunState::Interrupted);
            assert_eq!(restored.tasks[&task].state, TaskState::AwaitingReview);
            assert!(
                restored
                    .task_metadata(task)
                    .unwrap()
                    .review_blocked
                    .is_some()
            );
            assert!(restored.task_metadata(task).unwrap().reviews.is_empty());
            same(&restored.tasks[&task].usage, &receipt.tasks[&task].usage);
            same(&restored.tasks[&task].budget, &receipt.tasks[&task].budget);
            same(&restored.tools, &receipt.tools);
            same(
                &restored.task_metadata(review).unwrap().verdict,
                &receipt.task_metadata(review).unwrap().verdict,
            );
            same(
                &restored.tasks[&task].completion,
                &receipt.tasks[&task].completion,
            );
            same(
                &restored.tasks[&review].completion,
                &receipt.tasks[&review].completion,
            );
            assert!(matches!(
                verdict(&client, reviewer, review, run, execution.lease).await,
                Err(Error::TaskCompletionRejected(
                    TaskCompletionRejection::AlreadyCompleted
                ))
            ));
            let after = client.durable_snapshot().await.unwrap();
            same(&after.tasks[&task].usage, &receipt.tasks[&task].usage);
            assert!(after.task_metadata(task).unwrap().reviews.is_empty());
            assert_eq!(calls.get(), 0);
            assert_eq!(
                std::fs::read_to_string(root.path().join("effect")).unwrap(),
                evidence
            );
            client.shutdown().await.unwrap();
        })
        .await;
}
