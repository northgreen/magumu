use crate::*;
use magumu_session_api::collaboration::{Group, Member, Principal, TaskLink};
use proptest::prelude::*;

fn fixture() -> (Snapshot, ReviewCapabilities) {
    let (mut s, _, completion) = crate::lifecycle_tests::fixture();
    s.tasks.get_mut(&1).unwrap().completion = Some(completion);
    s.tasks.get_mut(&1).unwrap().state = TaskState::AwaitingReview;
    for id in [10, 11] {
        s.agents.insert(
            id,
            Agent {
                backend: None,
                id,
                name: "worker".into(),
                role: "reviewer".into(),
                model: "model".into(),
                workspace: "/tmp/review-test".into(),
                session: 100,
                current: None,
                queue: vec![],
                revision: 0,
                enabled: true,
            },
        );
    }
    s.roles.insert(
        "reviewer".into(),
        Role {
            name: "reviewer".into(),
            system_prompt: "review".into(),
            system_prompt_file: None,
            tools: vec![],
            disabled_tools: vec![],
            disabled_capabilities: vec![],
            capabilities: vec![],
            permissions: vec![],
            write: false,
            execute: false,
            manage: false,
            confirm_write: true,
        },
    );
    let capabilities = [10, 11]
        .into_iter()
        .map(|id| {
            (
                id,
                ReviewCapability {
                    model: "model".into(),
                    unsupported: false,
                },
            )
        })
        .collect();
    (s, capabilities)
}

fn group(s: &mut Snapshot, reviewer: Option<Id>) {
    s.collaboration.tasks.push(TaskLink {
        group: 30,
        task: 1,
        source: 50,
        author: Principal::User,
        reviewer,
    });
    s.collaboration.groups.push(Group {
        id: 30,
        name: "review".into(),
        revision: 0,
        coordinator: 10,
        members: [10, 11]
            .into_iter()
            .map(|agent| Member {
                agent,
                manager: false,
                explicit: true,
                automatic: false,
                interests: vec![],
            })
            .collect(),
        member_groups: vec![],
        automatic_rules: vec![],
        automatic_sources: vec![],
        automatic_exclusions: vec![],
        paused: false,
        budget: Default::default(),
    });
}

proptest! {
    #[test]
    fn independent_group_reviewer_required(self_review: bool) {
        let (mut s, facts) = fixture();
        group(&mut s, Some(if self_review { 10 } else { 11 }));
        let result = plan_review(&s, 1, &facts);
        if self_review {
            prop_assert!(matches!(result,
                Err(Failure::InvalidArguments(_))));
        } else {
            prop_assert_eq!(result.unwrap().reviewer,
                ReviewerSelection::Existing(11));
        }
    }

    #[test]
    fn group_without_explicit_reviewer_is_blocked(sequence: u64) {
        let (mut s, facts) = fixture();
        s.sequence = sequence;
        group(&mut s, None);
        let failure = plan_review(&s, 1, &facts).unwrap_err();
        prop_assert!(matches!(&failure, Failure::InvalidTransition(reason)
            if reason == "群Task自动审查需要明确的独立审查成员"));
        block_task_review(&s, 1, failure).unwrap().apply_to(&mut s).unwrap();
        prop_assert_eq!(s.task_metadata[&1].review_blocked.as_deref(),
            Some("审查受阻：InvalidTransition"));
    }

    #[test]
    fn source_revisions_reject_stale_plan(which in 0usize..6) {
        let (mut s, mut facts) = fixture();
        group(&mut s, Some(11));
        let plan = plan_review(&s, 1, &facts).unwrap();
        match which {
            0 => s.tasks.get_mut(&1).unwrap().revision += 1,
            1 => s.tasks.get_mut(&1).unwrap().lease += 1,
            2 => s.agents.get_mut(&11).unwrap().revision += 1,
            3 => s.collaboration.groups[0].revision += 1,
            4 => facts.get_mut(&11).unwrap().unsupported = true,
            _ => s.sequence += 1,
        }
        prop_assert!(plan.check_source(&s, &facts).is_err());
        prop_assert!(s.task_metadata.is_empty());
    }
}

#[test]
fn missing_reviewer_role_retains_unknown_blocked_classification() {
    let (mut s, facts) = fixture();
    s.roles.clear();
    let failure = plan_review(&s, 1, &facts).unwrap_err();
    assert_eq!(failure, Failure::Unknown("reviewer role".into()));
    block_task_review(&s, 1, failure)
        .unwrap()
        .apply_to(&mut s)
        .unwrap();
    assert_eq!(
        s.task_metadata[&1].review_blocked.as_deref(),
        Some("审查受阻：Unknown")
    );
}

#[test]
fn unsupported_completion_preserves_model_error() {
    let (mut s, mut facts) = fixture();
    facts.get_mut(&10).unwrap().unsupported = true;
    let failure = plan_review(&s, 1, &facts).unwrap_err();
    assert_eq!(failure, Failure::TaskCompletionUnavailable("model".into()));
    block_task_review(&s, 1, failure)
        .unwrap()
        .apply_to(&mut s)
        .unwrap();
    assert_eq!(
        s.task_metadata[&1].review_blocked.as_deref(),
        Some("审查受阻：TaskCompletionUnavailable")
    );
}

#[test]
fn missing_group_reviewer_preserves_cancelled_classification() {
    let (mut s, facts) = fixture();
    group(&mut s, Some(11));
    s.agents.remove(&11);
    assert_eq!(plan_review(&s, 1, &facts).unwrap_err(), Failure::Cancelled);
}

#[test]
fn plan_owns_prompt_relations_and_binding_read_set() {
    let (mut s, facts) = fixture();
    group(&mut s, Some(11));
    let plan = plan_review(&s, 1, &facts).unwrap();
    assert!(plan.draft.title.contains("独立审查 Task 1，成果 lease 7"));
    assert!(plan.draft.title.contains("子图证据"));
    plan.check_source(&s, &facts).unwrap();
    s.tasks.insert(2, crate::lifecycle_tests::task(2));
    s.sequence += 1; // Managed allocation may publish before binding.
    let decision = plan.bind(&s, 2, 11, &facts).unwrap();
    assert_eq!(decision.value.reviewer, 11);
    assert_eq!(decision.value.link.as_ref().unwrap().task, 2);
    s.collaboration.groups[0].revision += 1;
    assert!(decision.apply_to(&mut s).is_err());
    assert!(s.task_metadata.is_empty());
    assert_eq!(s.tasks[&1].revision, 0);
}

#[test]
fn fallback_returns_exact_creation_request_and_accepts_unrelated_state() {
    let (mut s, facts) = fixture();
    let plan = plan_review(&s, 1, &facts).unwrap();
    assert!(matches!(plan.reviewer,
        ReviewerSelection::Create { ref name, ref role, ref model, .. }
        if name == "Task 1 reviewer"
            && role == "reviewer" && model == "model"));
    s.sessions.insert(
        200,
        Session {
            recovery: Default::default(),
            id: 200,
            messages: vec![Message::text("user", "preserve")],
            summaries: vec![],
            context_tokens: 0,
            context_revision: 9,
        },
    );
    plan.check_source(&s, &facts).unwrap();
    s.tasks.insert(2, crate::lifecycle_tests::task(2));
    let decision = plan.bind(&s, 2, 11, &facts).unwrap();
    assert!(decision.value.link.is_none());
    decision.apply_to(&mut s).unwrap();
    assert_eq!(s.task_metadata[&1].review_task, Some(2));
    assert_eq!(s.task_metadata[&2].review_of.as_ref().unwrap().executor, 10);
    assert!(s.task_metadata[&2].started);
    assert_eq!(s.sessions[&200].messages[0].content, "preserve");
}
