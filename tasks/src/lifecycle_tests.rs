use crate::*;
use proptest::prelude::*;

fn applied<T>(source: &Snapshot, decision: TaskDecision<T>) -> Snapshot {
    let mut snapshot = source.clone();
    decision.apply_to(&mut snapshot).unwrap();
    snapshot
}

pub(super) fn task(id: Id) -> Task {
    Task {
        budget: TaskBudget::default(),
        usage: TaskUsage::default(),
        completion: None,
        acceptance: "verify".into(),
        parent: None,
        dependencies: vec![],
        execution: Execution {
            blocks: vec![],
            id,
            title: "goal".into(),
            assigned: Some(10),
            state: TaskState::Running,
            revision: 0,
            lease: 7,
            attempts: vec![20],
            result: None,
            error: None,
            authority: None,
            ceiling: None,
            handoff_ceilings: Default::default(),
        },
    }
}

pub(super) fn fixture() -> (Snapshot, CompletionControl, TaskCompletion) {
    let mut s = Snapshot::default();
    s.tasks.insert(1, task(1));
    s.runs.insert(
        20,
        Run {
            id: 20,
            agent: 10,
            task: 1,
            subject: ExecutionSubject::Task(1),
            lease: 7,
            state: RunState::Generating,
            prompt: String::new(),
            tools: vec![],
            text: String::new(),
            error: None,
            steps: 0,
            input_tokens: 0,
            output_tokens: 0,
            requests: vec![],
        },
    );
    let control = CompletionControl {
        present: true,
        cancelled: false,
        stopped: false,
        current: Some(1),
    };
    let completion = TaskCompletion {
        agent: 10,
        run: 20,
        lease: 7,
        summary: "done".into(),
    };
    (s, control, completion)
}

#[test]
fn completion_replay_and_late_candidates_have_no_effects() {
    let (s, control, completion) = fixture();
    let first = complete_task(&s, control, completion.clone(), 1).unwrap();
    assert!(s.tasks[&1].completion.is_none());
    assert_eq!(first.publish, vec![PublishRequest::Changed]);
    let first = applied(&s, first);
    assert_eq!(first.tasks[&1].revision, 1);
    let replay = complete_task(&first, control, completion.clone(), 1);
    assert!(matches!(
        replay,
        Err(Failure::TaskCompletionRejected(
            TaskCompletionRejection::AlreadyCompleted
        ))
    ));
    assert_eq!(first.tasks[&1].revision, 1);
    let mut newer = s.clone();
    newer.tasks.get_mut(&1).unwrap().lease += 1;
    assert!(matches!(
        complete_task(&newer, control, completion, 1),
        Err(Failure::TaskCompletionRejected(
            TaskCompletionRejection::Stale
        ))
    ));
    assert!(newer.tasks[&1].completion.is_none());
}

#[test]
fn cancellation_and_absent_control_reject_completion() {
    let (s, control, completion) = fixture();
    for changed in [
        CompletionControl {
            cancelled: true,
            ..control
        },
        CompletionControl {
            stopped: true,
            ..control
        },
    ] {
        assert!(matches!(
            complete_task(&s, changed, completion.clone(), 1),
            Err(Failure::TaskCompletionRejected(
                TaskCompletionRejection::Cancelled
            ))
        ));
    }
    assert!(matches!(
        check_task_completion(
            &s,
            20,
            CompletionControl {
                present: false,
                ..control
            }
        ),
        Err(Failure::TaskCompletionRejected(
            TaskCompletionRejection::Stale
        ))
    ));
    assert!(s.tasks[&1].completion.is_none());
}

#[test]
fn stop_requests_cancel_only_for_live_user_commands() {
    let (s, _, _) = fixture();
    let stopped =
        stop_task(&s, 1, true, "waiting".into(), "evidence".into(), None, true)
            .unwrap();
    assert_eq!(stopped.cancel, vec![CancelRequest { run: 20 }]);
    assert_eq!(applied(&s, stopped).tasks[&1].state, TaskState::Running);
    let worker = stop_task(
        &s,
        1,
        true,
        "waiting".into(),
        "evidence".into(),
        Some(20),
        true,
    )
    .unwrap();
    assert!(worker.cancel.is_empty());
    let idle = stop_task(
        &s,
        1,
        false,
        "failed".into(),
        "evidence".into(),
        None,
        false,
    )
    .unwrap();
    assert_eq!(applied(&s, idle).tasks[&1].state, TaskState::Failed);
    assert!(s.task_metadata(1).is_none());
}

fn review_fixture() -> Snapshot {
    let (mut s, _, _) = fixture();
    s.tasks.get_mut(&1).unwrap().state = TaskState::AwaitingReview;
    let mut review = task(2);
    review.assigned = Some(11);
    review.attempts = vec![21];
    s.tasks.insert(2, review);
    let mut run = s.runs[&20].clone();
    run.id = 21;
    run.agent = 11;
    run.task = 2;
    run.subject = ExecutionSubject::Task(2);
    run.state = RunState::Completed;
    s.runs.insert(21, run);
    s.task_metadata.insert(
        1,
        TaskMetadata {
            review_task: Some(2),
            ..Default::default()
        },
    );
    s.task_metadata.insert(
        2,
        TaskMetadata {
            review_of: Some(ReviewBinding {
                task: 1,
                artifact: 7,
                executor: 10,
            }),
            verdict: Some(ReviewVerdict {
                accepted: true,
                reason: "ok".into(),
            }),
            ..Default::default()
        },
    );
    s
}

#[test]
fn review_replay_and_stale_artifact_are_ignored() {
    let s = review_fixture();
    let first = finish_task_review(&s, 2, 21);
    assert_eq!(first.value, ReviewOutcome::Accepted);
    assert!(s.task_metadata[&1].reviews.is_empty());
    let first = applied(&s, first);
    assert_eq!(first.task_metadata[&1].reviews.len(), 1);
    let replay = finish_task_review(&first, 2, 21);
    assert_eq!(replay.value, ReviewOutcome::Ignored);
    assert!(replay.cancel.is_empty());
    assert!(replay.publish.is_empty());
    assert_eq!(applied(&first, replay).task_metadata[&1].reviews.len(), 1);
    let mut newer = s;
    newer.tasks.get_mut(&1).unwrap().lease += 1;
    let late = finish_task_review(&newer, 2, 21);
    assert_eq!(late.value, ReviewOutcome::Ignored);
    assert!(late.publish.is_empty());
    assert!(applied(&newer, late).task_metadata[&1].reviews.is_empty());
}

#[test]
fn failed_review_retains_target_and_blocks() {
    let mut s = review_fixture();
    s.runs.get_mut(&21).unwrap().state = RunState::Failed;
    let failed = finish_task_review(&s, 2, 21);
    assert_eq!(failed.value, ReviewOutcome::Blocked);
    let failed = applied(&s, failed);
    assert_eq!(failed.tasks[&1].state, TaskState::AwaitingReview);
    assert!(failed.task_metadata[&1].review_blocked.is_some());
    assert!(failed.task_metadata[&1].reviews.is_empty());
}

#[test]
fn rejection_requests_host_reassignment_to_original_executor() {
    let mut s = review_fixture();
    s.task_metadata
        .get_mut(&2)
        .unwrap()
        .verdict
        .as_mut()
        .unwrap()
        .accepted = false;
    let rejected = finish_task_review(&s, 2, 21);
    assert_eq!(
        rejected.value,
        ReviewOutcome::Reassign { task: 1, agent: 10 }
    );
    let rejected = applied(&s, rejected);
    assert_eq!(rejected.task_metadata[&1].reviews.len(), 1);
    assert!(rejected.tasks[&1].title.contains("审查返工"));
}

proptest! {
    #[test]
    fn large_history_and_unrelated_updates_keep_allocations(
        count in 128usize..256, width in 1024usize..4096,
    ) {
        let (mut s, control, completion) = fixture();
        s.sessions.insert(100, Session {
            recovery: Default::default(), id: 100,
            messages: (0..count).map(|_| {
                Message::text("user", "x".repeat(width))
            }).collect(),
            summaries: vec![], context_tokens: 0, context_revision: 0,
        });
        let messages = s.sessions[&100].messages.as_ptr();
        let content = s.sessions[&100].messages[0].content.as_ptr();
        let decision = complete_task(&s, control, completion, 1).unwrap();
        // Changes in another domain after construction must survive apply.
        s.sessions.get_mut(&100).unwrap().context_revision = 99;
        s.collaboration.tasks.push(magumu_session_api::collaboration::TaskLink {
            group: 30, task: 40, source: 50,
            author: magumu_session_api::collaboration::Principal::User,
            reviewer: None,
        });
        let links = s.collaboration.tasks.as_ptr();
        let sequence = s.sequence;
        decision.apply_to(&mut s).unwrap();
        prop_assert_eq!(s.sequence, sequence);
        prop_assert_eq!(s.sessions[&100].messages.as_ptr(), messages);
        prop_assert_eq!(s.sessions[&100].messages[0].content.as_ptr(), content);
        prop_assert_eq!(s.sessions[&100].messages[0].content.len(), width);
        prop_assert_eq!(s.sessions[&100].messages.len(), count);
        prop_assert_eq!(s.sessions[&100].context_revision, 99);
        prop_assert_eq!(s.collaboration.tasks.as_ptr(), links);
        prop_assert_eq!(s.collaboration.tasks[0].task, 40);
    }

    #[test]
    fn stale_apply_is_atomic_across_ancestor_updates(
        conflict in 0usize..3,
    ) {
        let (mut s, _, _) = fixture();
        let mut child = task(2);
        child.parent = Some(1);
        s.tasks.insert(2, child);
        let decision = admit_task_tool(&s, 2).unwrap();
        match conflict {
            0 => s.sequence += 1,
            1 => s.tasks.get_mut(&2).unwrap().revision += 1,
            _ => s.tasks.get_mut(&2).unwrap().lease += 1,
        }
        let sequence = s.sequence;
        prop_assert!(decision.apply_to(&mut s).is_err());
        prop_assert_eq!(s.tasks[&1].revision, 0);
        prop_assert_eq!(s.tasks[&1].usage.tool_calls, 0);
        prop_assert_eq!(s.tasks[&2].usage.tool_calls, 0);
        prop_assert!(s.task_metadata.is_empty());
        prop_assert_eq!(s.sequence, sequence);
    }
}

#[test]
fn metadata_only_candidate_replay_is_rejected() {
    let (mut s, _, _) = fixture();
    let decision = record_manual_review(&s, 1, true, "ok".into()).unwrap();
    decision.clone().apply_to(&mut s).unwrap();
    assert!(decision.apply_to(&mut s).is_err());
    assert_eq!(s.task_metadata[&1].reviews.len(), 1);
}

proptest! {
    #[test]
    fn same_sequence_dependency_candidates_cannot_form_cycle(
        reverse: bool, sequence: u64,
    ) {
        let (mut s, _, _) = fixture();
        s.sequence = sequence;
        s.tasks.insert(2, task(2));
        let a = if reverse { 2 } else { 1 };
        let b = if reverse { 1 } else { 2 };
        let first = set_task_dependencies(&s, a, vec![b], false).unwrap();
        let second = set_task_dependencies(&s, b, vec![a], false).unwrap();
        first.apply_to(&mut s).unwrap();
        prop_assert_eq!(s.sequence, sequence);
        prop_assert!(second.apply_to(&mut s).is_err());
        prop_assert_eq!(&s.tasks[&a].dependencies, &vec![b]);
        prop_assert!(s.tasks[&b].dependencies.is_empty());
        prop_assert_eq!(s.tasks[&b].revision, 0);
        prop_assert!(s.task_metadata.is_empty());
    }

    #[test]
    fn graph_read_guard_accepts_unrelated_session_updates(
        revision: u64,
    ) {
        let (mut s, _, _) = fixture();
        s.tasks.insert(2, task(2));
        let decision = set_task_dependencies(&s, 1, vec![2], false).unwrap();
        s.sessions.insert(100, Session {
            recovery: Default::default(), id: 100,
            messages: vec![Message::text("user", "unrelated update")],
            summaries: vec![], context_tokens: 0,
            context_revision: revision,
        });
        let content = s.sessions[&100].messages[0].content.as_ptr();
        decision.apply_to(&mut s).unwrap();
        prop_assert_eq!(s.sessions[&100].context_revision, revision);
        prop_assert_eq!(s.sessions[&100].messages[0].content.as_ptr(), content);
        prop_assert_eq!(&s.tasks[&1].dependencies, &vec![2]);
    }
}

#[test]
fn completion_rejects_changed_run_read_without_writes() {
    let (mut s, control, completion) = fixture();
    let decision = complete_task(&s, control, completion, 1).unwrap();
    s.runs.get_mut(&20).unwrap().state = RunState::Cancelled;
    assert!(decision.apply_to(&mut s).is_err());
    assert!(s.tasks[&1].completion.is_none());
    assert_eq!(s.tasks[&1].revision, 0);
    assert!(s.task_metadata.is_empty());
}

#[test]
fn blocked_review_guards_review_metadata_read() {
    let mut s = review_fixture();
    s.runs.get_mut(&21).unwrap().state = RunState::Failed;
    let blocked = finish_task_review(&s, 2, 21);
    record_manual_review(&s, 2, true, "new fact".into())
        .unwrap()
        .apply_to(&mut s)
        .unwrap();
    assert!(blocked.apply_to(&mut s).is_err());
    assert!(s.task_metadata[&1].review_blocked.is_none());
    assert_eq!(s.tasks[&1].revision, 0);
}

#[test]
fn graph_guard_rejects_identity_set_changes() {
    let (mut s, _, _) = fixture();
    s.tasks.insert(2, task(2));
    let decision = set_task_dependencies(&s, 1, vec![2], false).unwrap();
    s.tasks.insert(3, task(3));
    assert!(decision.apply_to(&mut s).is_err());
    assert!(s.tasks[&1].dependencies.is_empty());
    assert_eq!(s.tasks[&1].revision, 0);
}

#[test]
fn budget_guards_every_ancestor_read_before_any_reservation() {
    let (mut s, _, _) = fixture();
    let mut child = task(2);
    child.parent = Some(1);
    s.tasks.insert(2, child);
    let budget = admit_task_model(&s, 2, 10, Some(20), false).unwrap();
    record_manual_review(&s, 1, true, "ancestor update".into())
        .unwrap()
        .apply_to(&mut s)
        .unwrap();
    assert!(budget.apply_to(&mut s).is_err());
    for id in [1, 2] {
        assert_eq!(s.tasks[&id].usage.model_requests, 0);
        assert_eq!(s.tasks[&id].usage.input_tokens, 0);
        assert_eq!(s.tasks[&id].usage.output_tokens, 0);
    }
    assert_eq!(s.tasks[&2].revision, 0);
}
