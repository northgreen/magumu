//! shadow 多终点子图的实际准入边与版本化审查标记。
use super::*;
use magumu_session_api::{
    ReviewBinding, ReviewVerdict, TaskMetadata, TaskReview, TaskShadow,
};
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn shadow_multi_sink_split_shows_inherited_and_join_edges(
        base in 1u64..10000,
        nested in any::<bool>(),
    ) {
        let mut snapshot = Snapshot::default();
        for offset in 0..7 {
            let dependencies = match offset {
                1 => vec![base],
                3 | 4 => vec![base + 2],
                _ => vec![],
            };
            let task = super::tests::task(
                base + offset, dependencies, TaskState::Blocked,
            );
            snapshot.tasks.insert(task.id, task);
        }
        let original = TaskMetadata {
            split_children: vec![base + 2, base + 3, base + 4],
            shadow: Some(TaskShadow {
                executor: None,
                authority: None,
                ceiling: None,
                handoff_ceilings: vec![],
                title: format!("shadow-{base}"),
                acceptance: format!("full-acceptance-{base}"),
                budget: Default::default(),
                usage: Default::default(),
                dependencies: vec![base],
            }),
            reviews: vec![TaskReview {
                automatic: true,
                reviewer: Some(base + 20),
                run: Some(base + 30),
                artifact: base,
                verdict: ReviewVerdict {
                    accepted: true,
                    reason: format!("old-artifact-{base}"),
                },
            }],
            ..Default::default()
        };
        let mut metadata = BTreeMap::from([(base + 1, original)]);
        for offset in 2..5 {
            metadata.insert(base + offset, TaskMetadata {
                split_parent: Some(base + 1),
                split_children: if offset == 2 && nested {
                    vec![base + 5]
                } else { vec![] },
                ..Default::default()
            });
        }
        if nested {
            metadata.insert(base + 5, TaskMetadata {
                split_parent: Some(base + 2),
                ..Default::default()
            });
        }
        metadata.insert(base + 6, TaskMetadata {
            review_of: Some(ReviewBinding {
                task: base + 1, artifact: base, executor: base + 10,
            }),
            ..Default::default()
        });
        let mut value = serde_json::to_value(&snapshot).unwrap();
        value["task_metadata"] = serde_json::to_value(metadata).unwrap();
        let snapshot: Snapshot = serde_json::from_value(value).unwrap();
        let items = items(&snapshot);
        let node = |index: usize| items[index].task_node.as_ref().unwrap();
        prop_assert_eq!(&node(1).dependencies,
            &vec![base, base + 2, base + 3, base + 4]);
        prop_assert_eq!(&node(3).dependencies, &vec![base, base + 2]);
        prop_assert_eq!(&node(4).dependencies, &vec![base, base + 2]);
        prop_assert_eq!(&node(6).dependencies, &vec![base]);
        if nested {
            prop_assert_eq!(&node(5).dependencies, &vec![base]);
            prop_assert_eq!(&node(2).dependencies, &vec![base, base + 5]);
        }
        let (ordered, cyclic) = order(&items);
        prop_assert!(!cyclic);
        let position = |index| {
            ordered.iter().position(|&i| i == index).unwrap()
        };
        prop_assert!(position(0) < position(2));
        prop_assert!(position(2) < position(3));
        prop_assert!(position(3) < position(1));
        prop_assert!(position(4) < position(1));
        let graph = layout(&items, 1, 120);
        let text = graph.lines.iter().map(ToString::to_string)
            .collect::<Vec<_>>().join("\n");
        prop_assert!(text.contains("继承"));
        prop_assert!(text.contains("拆分汇合"));
        prop_assert!(text.contains("shadow 原任务"));
        prop_assert!(text.contains("历史自动审查"));
        prop_assert!(text.contains("自动审查任务"));
        prop_assert!(text.contains('▼'));
        if let Ok(directory) = std::env::var("MAGUMU_DAG_SCREEN_DIR") {
            std::fs::write(format!("{directory}/dag-split.txt"), text).unwrap();
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn reviewer_inherits_origin_and_split_gates_without_origin_edge(
        base in 1u64..10000,
        self_gate in any::<bool>(),
    ) {
        let mut snapshot = Snapshot::default();
        for offset in 0..6 {
            let dependencies = match offset {
                1 => vec![base],
                2 if self_gate => vec![base + 3, base + 4],
                2 => vec![base + 4],
                4 => vec![base + 5],
                _ => vec![],
            };
            let task = super::tests::task(
                base + offset, dependencies, TaskState::Blocked,
            );
            snapshot.tasks.insert(task.id, task);
        }
        let metadata = BTreeMap::from([
            (base + 1, TaskMetadata {
                split_children: vec![base + 2], ..Default::default()
            }),
            (base + 2, TaskMetadata {
                split_parent: Some(base + 1), ..Default::default()
            }),
            (base + 3, TaskMetadata {
                started: true,
                review_of: Some(ReviewBinding {
                    task: base + 2, artifact: base, executor: base + 20,
                }),
                split_parent: Some(base + 4),
                ..Default::default()
            }),
        ]);
        let mut value = serde_json::to_value(&snapshot).unwrap();
        value["task_metadata"] = serde_json::to_value(metadata).unwrap();
        let mut snapshot: Snapshot = serde_json::from_value(value).unwrap();
        snapshot.tasks.get_mut(&(base + 2)).unwrap().state =
            TaskState::AwaitingReview;
        snapshot.tasks.get_mut(&(base + 2)).unwrap().lease = base;
        snapshot.tasks.get_mut(&(base + 2)).unwrap().assigned =
            Some(base + 20);
        snapshot.approval.workspace.yolo = Some(true);
        let items = items(&snapshot);
        let reviewer = items[3].task_node.as_ref().unwrap();
        prop_assert_eq!(&reviewer.dependencies, &vec![base, base + 4]);
        prop_assert!(!reviewer.dependencies.contains(&(base + 2)));
        prop_assert!(!reviewer.dependencies.contains(&(base + 3)));
        prop_assert!(!reviewer.dependencies.contains(&(base + 5)));
        prop_assert!(!order(&items).1);
        prop_assert!(!snapshot.task_ready(base + 3));
        snapshot.tasks.get_mut(&base).unwrap().state = TaskState::Completed;
        snapshot.tasks.get_mut(&(base + 4)).unwrap().state =
            TaskState::Completed;
        prop_assert_eq!(snapshot.task_ready(base + 3), !self_gate);
    }
}
use magumu_tasks::TaskSnapshotExt;
