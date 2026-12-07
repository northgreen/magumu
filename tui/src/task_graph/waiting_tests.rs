//! 随机身份与门控组合验证等待投影，快照始终保持原事实。
use super::{metadata, tests::task, *};
use magumu_session_api::{Agent, Interaction, InteractionKind, Run, RunState};
use magumu_session_api::{ExecutionSubject, TaskMetadata};
use proptest::prelude::*;

fn queued(base: Id, with_metadata: bool) -> Snapshot {
    let mut snapshot = Snapshot::default();
    let mut task = task(base, vec![], TaskState::Queued);
    task.assigned = Some(base + 1);
    snapshot.tasks.insert(base, task);
    snapshot.agents.insert(
        base + 1,
        Agent {
            id: base + 1,
            name: format!("agent-{base}"),
            role: "worker".into(),
            model: "local".into(),
            backend: None,
            workspace: std::env::temp_dir(),
            session: base + 2,
            current: None,
            queue: vec![base],
            revision: 1,
            enabled: true,
        },
    );
    if with_metadata {
        snapshot.task_metadata.insert(
            base,
            TaskMetadata {
                started: true,
                ..Default::default()
            },
        );
    }
    snapshot
}

fn run(snapshot: &mut Snapshot, base: Id, state: RunState) {
    snapshot.tasks.get_mut(&base).unwrap().state = TaskState::Running;
    snapshot.tasks.get_mut(&base).unwrap().attempts = vec![base + 3];
    snapshot.agents.get_mut(&(base + 1)).unwrap().current = Some(base);
    snapshot.runs.insert(
        base + 3,
        Run {
            id: base + 3,
            task: base,
            subject: ExecutionSubject::Task(base),
            agent: base + 1,
            lease: 0,
            state,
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
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]
    #[test]
    fn queued_and_running_use_snapshot_facts(
        base in 1u64..10000,
        with_metadata in any::<bool>(),
        in_queue in any::<bool>(),
        busy in any::<bool>(),
    ) {
        let mut snapshot = queued(base, with_metadata);
        if let Some(meta) = snapshot.task_metadata.get_mut(&base) {
            meta.reviews.push(magumu_session_api::TaskReview {
                automatic: false, reviewer: None, run: None, artifact: base,
                verdict: magumu_session_api::ReviewVerdict {
                    accepted: false, reason: format!("历史返工-{base}"),
                },
            });
        }
        let agent = snapshot.agents.get_mut(&(base + 1)).unwrap();
        if !in_queue { agent.queue.clear(); }
        if busy { agent.current = Some(base + 4); }
        let view = metadata::project(&snapshot, &snapshot.tasks[&base]);
        prop_assert_eq!(view.state, if in_queue {
            "排队待执行"
        } else { "等待调度" });
        prop_assert!(view.reason.contains("等待调度/执行槽，尚未开始"));
        prop_assert_eq!(view.reason.contains("当前执行"), busy);
        for (state, reason) in [
            (RunState::Queued, "等待执行资源"),
            (RunState::Generating, "模型正在生成"),
            (RunState::Compressing, "正在压缩上下文"),
            (RunState::ExecutingTools, "正在执行工具"),
        ] {
            run(&mut snapshot, base, state.clone());
            let view = metadata::project(&snapshot, &snapshot.tasks[&base]);
            prop_assert!(view.reason.contains(reason));
            prop_assert_eq!(view.state, if state == RunState::Queued {
                "等待资源"
            } else { "运行" });
            prop_assert_eq!(&snapshot.tasks[&base].state, &TaskState::Running);
        }
    }

    #[test]
    fn task_gates_remain_distinct_from_resource_queue(
        base in 1u64..10000,
        blocked in any::<bool>(),
        ancestor in any::<bool>(),
    ) {
        let mut snapshot = queued(base, true);
        if blocked {
            snapshot.tasks.get_mut(&base).unwrap().state = TaskState::Blocked;
        }
        let gate = if ancestor { base + 5 } else { base };
        if ancestor {
            snapshot.tasks.insert(gate,
                task(gate, vec![], TaskState::AwaitingReview));
            snapshot.task_metadata.get_mut(&base).unwrap().split_parent =
                Some(gate);
            snapshot.task_metadata.insert(gate, TaskMetadata {
                started: true, ..Default::default()
            });
        }
        snapshot.task_metadata.get_mut(&gate).unwrap().paused = true;
        let view = metadata::project(&snapshot, &snapshot.tasks[&base]);
        prop_assert_eq!(view.state, "等待暂停门控");
        let gate_label = format!("#{gate}");
        prop_assert!(view.reason.contains(&gate_label));
        snapshot.task_metadata.get_mut(&gate).unwrap().paused = false;
        snapshot.tasks.get_mut(&gate).unwrap().dependencies = vec![base + 6];
        let view = metadata::project(&snapshot, &snapshot.tasks[&base]);
        prop_assert_eq!(view.state, "等待依赖");
        let child_label = format!("#{}", base + 6);
        prop_assert!(view.reason.contains(&child_label));
        snapshot.tasks.get_mut(&gate).unwrap().dependencies.clear();
        snapshot.tasks.get_mut(&base).unwrap().assigned = None;
        let view = metadata::project(&snapshot, &snapshot.tasks[&base]);
        prop_assert_eq!(view.state, "等待执行者");
        prop_assert_eq!(view.reason, "等待分配执行者");
        snapshot.tasks.get_mut(&base).unwrap().assigned = Some(base + 1);
        snapshot.task_metadata.get_mut(&base).unwrap().started = false;
        let view = metadata::project(&snapshot, &snapshot.tasks[&base]);
        prop_assert_eq!(view.state, "就绪（待启动）");
        prop_assert_eq!(view.reason, "等待显式开始任务");
    }

    #[test]
    fn current_question_is_shown_and_stale_questions_are_excluded(
        base in 1u64..10000,
        expired in any::<bool>(),
        answered in any::<bool>(),
        old_lease in any::<bool>(),
        approval in any::<bool>(),
    ) {
        let mut snapshot = queued(base, true);
        run(&mut snapshot, base, RunState::AwaitingInput);
        let question = format!("磁盘安全余量不足，是否允许本次操作 {base}？");
        snapshot.interactions.insert(base + 4, Interaction {
            id: base + 4, agent: base + 1, task: base,
            run: base + 3, lease: u64::from(old_lease),
            kind: if approval {
                InteractionKind::Approval {
                    tool: "resource.request".into(),
                    arguments: serde_json::json!({"disk_bytes": base}),
                }
            } else {
                InteractionKind::Question {
                    question: question.clone(), options: vec![],
                }
            },
            answer: answered.then(|| "allow_once".into()), expired,
        });
        let view = metadata::project(&snapshot, &snapshot.tasks[&base]);
        prop_assert_eq!(view.state, "等待输入");
        let expected = if approval {
            format!("等待批准工具 resource.request：{{\"disk_bytes\":{base}}}")
        } else { question };
        prop_assert_eq!(view.reason.contains(&expected),
            !(expired || answered || old_lease));
        let document = items(&snapshot);
        let details = &document[0].task_node.as_ref().unwrap().details;
        prop_assert!(details.contains(&view.reason));
        // 租约改变后，旧 Run 阶段亦不能成为新任务的等待原因。
        snapshot.tasks.get_mut(&base).unwrap().lease += 1;
        let view = metadata::project(&snapshot, &snapshot.tasks[&base]);
        prop_assert_eq!(view.state, "运行");
        prop_assert_eq!(view.reason, "—");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn blocked_stop_and_disabled_executor_keep_concrete_reasons(
        base in 1u64..10000,
    ) {
        let mut snapshot = queued(base, true);
        snapshot.agents.get_mut(&(base + 1)).unwrap().enabled = false;
        let view = metadata::project(&snapshot, &snapshot.tasks[&base]);
        prop_assert_eq!(view.state, "等待执行者");
        prop_assert!(view.reason.contains("已停用"));
        snapshot.tasks.get_mut(&base).unwrap().state = TaskState::Blocked;
        let reason = format!("等待凭据-{base}");
        snapshot.task_metadata.get_mut(&base).unwrap().stop =
            Some(magumu_session_api::TaskStop {
                blocked: true, reason: reason.clone(),
                evidence: format!("输入缺失-{base}"), run: None, lease: 0,
            });
        let view = metadata::project(&snapshot, &snapshot.tasks[&base]);
        prop_assert_eq!(view.state, "阻塞");
        prop_assert_eq!(view.reason, reason);
        prop_assert!(!snapshot.task_ready(base));
        prop_assert_eq!(&snapshot.tasks[&base].state, &TaskState::Blocked);
    }
}
use magumu_tasks::TaskSnapshotExt;
