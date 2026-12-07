use magumu_session_api::*;
use magumu_tasks::*;
use proptest::prelude::*;

fn task(id: Id) -> Task {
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
            assigned: None,
            state: TaskState::Unassigned,
            revision: 0,
            lease: 0,
            attempts: vec![],
            result: None,
            error: None,
            authority: None,
            ceiling: None,
            handoff_ceilings: Default::default(),
        },
    }
}

fn node(dependencies: Vec<usize>) -> TaskSplitNode {
    TaskSplitNode {
        title: "goal".into(),
        acceptance: "verify".into(),
        coverage: "all".into(),
        dependencies,
        agent: None,
    }
}

proptest! {
    #[test]
    fn split_dag_accepts_forward_chain(size in 1usize..50) {
        let nodes: Vec<_> = (0..size).map(|i| {
            node(if i == 0 { vec![] } else { vec![i - 1] })
        }).collect();
        prop_assert!(validate_split(&nodes).is_ok());
    }

    #[test]
    fn split_cycle_rejected(size in 2usize..50) {
        let nodes: Vec<_> = (0..size)
            .map(|i| node(vec![(i + 1) % size])).collect();
        prop_assert!(matches!(validate_split(&nodes),
            Err(Failure::InvalidTransition(_))));
    }

    #[test]
    fn ancestors_reserve_atomically(limit in 1u64..100, used in 0u64..100) {
        let mut snapshot = Snapshot::default();
        let mut parent = task(1);
        parent.budget.max_tool_calls = Some(limit);
        parent.usage.tool_calls = used;
        let mut child = task(2);
        child.parent = Some(1);
        snapshot.tasks.insert(1, parent);
        snapshot.tasks.insert(2, child);
        let result = admit_task_tool(&snapshot, 2);
        prop_assert_eq!(snapshot.tasks[&1].usage.tool_calls, used);
        prop_assert_eq!(snapshot.tasks[&2].usage.tool_calls, 0);
        if used < limit {
            let decision = result.unwrap();
            let mut applied = snapshot.clone();
            decision.apply_to(&mut applied).unwrap();
            prop_assert_eq!(applied.tasks[&1].usage.tool_calls,
                used + 1);
            prop_assert_eq!(applied.tasks[&2].usage.tool_calls, 1);
        } else {
            prop_assert!(matches!(result,
                Err(Failure::TaskBudgetExceeded(
                    TaskBudgetDimension::ToolCalls))));
        }
    }

    #[test]
    fn ancestor_pause_gates_descendants(paused: bool) {
        let mut snapshot = Snapshot::default();
        snapshot.tasks.insert(1, task(1));
        snapshot.tasks.insert(2, task(2));
        snapshot.task_metadata.insert(1, TaskMetadata {
            paused, ..Default::default()
        });
        snapshot.task_metadata.insert(2, TaskMetadata {
            started: true, split_parent: Some(1), ..Default::default()
        });
        prop_assert_eq!(snapshot.task_ready(2), !paused);
    }

    #[test]
    fn ancestry_cycles_return_typed_failure(size in 2u64..40) {
        let mut snapshot = Snapshot::default();
        for id in 1..=size {
            let mut value = task(id);
            value.parent = Some(if id == size { 1 } else { id + 1 });
            snapshot.tasks.insert(id, value);
        }
        prop_assert!(matches!(snapshot.task_budget_chain(1),
            Err(Failure::InvalidTransition(_))));
        prop_assert_eq!(snapshot.task_scope_chain(1).unwrap(), vec![1]);
    }

    #[test]
    fn budget_zero_is_rejected(steps in 1usize..1000) {
        let value = TaskBudget {
            max_tool_calls: Some(0), ..Default::default()
        };
        prop_assert!(matches!(value.freeze(Some(steps)),
            Err(Failure::InvalidArguments(_))));
    }
}

#[test]
fn retry_preserves_output_reservation() {
    let mut snapshot = Snapshot::default();
    let mut value = task(1);
    value.budget.max_output_tokens = Some(10);
    value.usage.output_tokens = 4;
    snapshot.tasks.insert(1, value);
    assert!(matches!(
        admit_task_model(&snapshot, 1, 1, Some(7), true),
        Err(Failure::TaskBudgetExceeded(
            TaskBudgetDimension::OutputTokens
        ))
    ));
    let first = admit_task_model(&snapshot, 1, 1, Some(7), false).unwrap();
    assert_eq!(first.value, Some(6));
    assert_eq!(snapshot.tasks[&1].usage.output_tokens, 4);
    first.apply_to(&mut snapshot).unwrap();
    assert_eq!(snapshot.tasks[&1].usage.output_tokens, 10);
}

#[test]
fn typed_failure_maps_to_same_wire_error() {
    let error: Error =
        Failure::TaskCompletionRejected(TaskCompletionRejection::MixedBatch)
            .into();
    assert!(matches!(
        error,
        Error::TaskCompletionRejected(TaskCompletionRejection::MixedBatch)
    ));
}
