//! 用户任务操作使用真实节点身份和当前修订，解析保持原文。
use super::*;
use proptest::prelude::*;

fn fixture(task: Id, revision: u64) -> Ui {
    let mut snapshot = Snapshot::default();
    snapshot.tasks.insert(
        task,
        Task {
            budget: TaskBudget::default(),
            usage: TaskUsage::default(),
            completion: None,
            execution: Execution {
                blocks: vec![],
                id: task,
                title: "待分配".into(),
                assigned: None,
                state: TaskState::Unassigned,
                revision,
                lease: 0,
                attempts: vec![],
                result: None,
                error: None,
                authority: None,
                ceiling: None,
                handoff_ceilings: Default::default(),
            },
            acceptance: "核对证据".into(),
            parent: None,
            dependencies: vec![],
        },
    );
    Ui::new(snapshot)
}

fn focus_tasks(ui: &mut Ui) {
    ui.select_view(View::Tasks).unwrap();
    let window = ui
        .desktop
        .windows()
        .find(|window| {
            ui.desktop.buffer(window.buffer).unwrap().content.kind
                == crate::BufferKind::Tasks
        })
        .unwrap()
        .id;
    ui.desktop.focus(window).unwrap();
}

fn action_command(ui: &mut Ui, id: &str, args: serde_json::Value) -> Command {
    match crate::actions::execute(ui, id, &args).unwrap() {
        crate::actions::Outcome::Done(Some(command)) => *command,
        _ => panic!("任务动作必须提交真实业务命令"),
    }
}

proptest! {
    #[test]
    fn parameter_actions_pass_the_global_dispatch_boundary(
        task in 1u64..1000,
        agent in 1001u64..2000,
        text in "[a-z一-龥]{1,24}",
    ) {
        let mut ui = fixture(task, 0);
        focus_tasks(&mut ui);
        let command = action_command(&mut ui, "agent.task.create",
            serde_json::json!({"title": text, "acceptance": text}));
        prop_assert!(matches!(command, Command::CreateTask { .. }),
            "创建动作须提交创建命令");
        let command = action_command(&mut ui, "agent.task.assign",
            serde_json::json!({"agent": agent}));
        prop_assert!(matches!(command, Command::AssignTask {
            task: id, agent: owner, ..
        } if id == task && owner == agent), "分配动作须绑定节点与执行者");
        let command = action_command(&mut ui, "agent.task.dependencies",
            serde_json::json!({"dependencies": [agent]}));
        prop_assert!(matches!(command, Command::SetTaskDependencies {
            task: id, dependencies, ..
        } if id == task && dependencies == vec![agent]),
            "依赖动作须绑定原始依赖");
        let node = serde_json::json!({
            "title": text, "acceptance": text, "coverage": text,
            "dependencies": [], "agent": agent,
        });
        let command = action_command(&mut ui, "agent.task.split",
            serde_json::json!({"nodes": [node]}));
        prop_assert!(matches!(command, Command::SplitTask {
            task: id, nodes, ..
        } if id == task && nodes.len() == 1), "拆分动作须保留子节点");
        let command = action_command(&mut ui, "agent.task.rework",
            serde_json::json!({"instruction": text}));
        prop_assert!(matches!(command, Command::Rework {
            task: id, instruction, ..
        } if id == task && instruction == text), "返工动作须保留要求");
        for action in ["agent.task.create", "agent.task.assign",
            "agent.task.dependencies", "agent.task.split",
            "agent.task.rework"] {
            prop_assert!(crate::actions::execute(&mut ui, action,
                &serde_json::json!({"unrecognized": true})).is_err(),
                "任务动作须拒绝未知字段");
        }
        prop_assert!(ui.snapshot.tasks[&task].assigned.is_none());
    }

    #[test]
    fn create_is_unassigned_and_preserves_original_body(
        title in "[a-z一-龥][a-z一-龥 \\\"-]{0,40}",
        acceptance in "[a-z一-龥][a-z一-龥 |\\\"-]{0,40}",
    ) {
        let mut ui = Ui::new(Snapshot::default());
        let text = format!("/new-task {title}|{acceptance}");
        let before = ui.snapshot.sequence;
        let command = ui.command(text).unwrap().unwrap();
        let Command::CreateTask {
            title: actual_title,
            acceptance: actual_acceptance,
            parent,
            dependencies,
        } = command else {
            panic!("创建入口须保留未分配任务语义");
        };
        prop_assert_eq!(actual_title, title);
        prop_assert_eq!(actual_acceptance, acceptance);
        prop_assert!(parent.is_none());
        prop_assert!(dependencies.is_empty());
        prop_assert_eq!(ui.snapshot.sequence, before);
        prop_assert!(ui.snapshot.tasks.is_empty());
    }

    #[test]
    fn empty_task_fields_are_rejected(spaces in " {0,12}") {
        for body in [spaces.clone(), format!("{spaces}|验收"),
            format!("目标|{spaces}")] {
            prop_assert!(task_body(&body).is_err());
        }
    }

    #[test]
    fn assign_and_start_are_separate_commands(
        task in 1u64..1000,
        agent in 1001u64..2000,
        revision in 0u64..1000,
    ) {
        let mut ui = fixture(task, revision);
        let command = ui.command(format!("/assign {task} {agent}"))
            .unwrap().unwrap();
        prop_assert!(matches!(command, Command::AssignTask {
            task: id, agent: owner, revision: rev,
        } if id == task && owner == agent && rev == revision),
            "分配命令须绑定当前修订");
        let command = ui.command(format!("/run-task {task}"))
            .unwrap().unwrap();
        prop_assert!(matches!(command, Command::StartAssignedTask {
            task: id, revision: rev,
        } if id == task && rev == revision), "开始命令须绑定当前修订");
        prop_assert!(ui.snapshot.tasks[&task].assigned.is_none());
        prop_assert_eq!(&ui.snapshot.tasks[&task].state,
            &TaskState::Unassigned);
    }

    #[test]
    fn dependency_edits_bind_current_revision(
        task in 1u64..1000,
        revision in 0u64..1000,
        ids in prop::collection::vec(1001u64..2000, 1..8),
    ) {
        let mut ui = fixture(task, revision);
        let list = ids.iter().map(ToString::to_string)
            .collect::<Vec<_>>().join(",");
        let command = ui.command(format!("/dependencies {task} {list}"))
            .unwrap().unwrap();
        let Command::SetTaskDependencies {
            task: actual, revision: rev, dependencies,
        } = command else { panic!("依赖须经协调器命令修改") };
        prop_assert_eq!(actual, task);
        prop_assert_eq!(rev, revision);
        prop_assert_eq!(dependencies, ids);
        prop_assert!(ui.snapshot.tasks[&task].dependencies.is_empty());
        prop_assert!(matches!(
            ui.command(format!("/dependencies {task} none")).unwrap(),
            Some(Command::SetTaskDependencies { dependencies, .. })
                if dependencies.is_empty()
        ), "清空依赖须显式发布空数组");
    }

    #[test]
    fn split_json_preserves_local_dependencies_and_coverage(
        task in 1u64..1000,
        title in "[a-z一-龥]{1,24}",
        proof in "[a-z一-龥]{1,24}",
    ) {
        let mut ui = fixture(task, 0);
        let nodes = serde_json::json!([
            {"title": title, "acceptance": proof,
                "coverage": proof, "dependencies": [], "agent": null},
            {"title": title, "acceptance": proof,
                "coverage": proof, "dependencies": [0], "agent": null},
        ]);
        let command = ui.command(format!("/split-task {task} {nodes}"))
            .unwrap().unwrap();
        let Command::SplitTask { task: actual, revision, nodes } = command
            else { panic!("拆分须经协调器原子发布") };
        prop_assert_eq!(actual, task);
        prop_assert_eq!(revision, 0);
        prop_assert_eq!(nodes.len(), 2);
        prop_assert_eq!(&nodes[0].title, &title);
        prop_assert_eq!(&nodes[0].coverage, &proof);
        prop_assert_eq!(&nodes[1].dependencies, &vec![0]);
        prop_assert_eq!(ui.snapshot.tasks.len(), 1);
    }

    #[test]
    fn actions_preserve_title_delimiters_and_reject_unknown_fields(
        title in "[a-z一-龥|]{1,32}",
        acceptance in "[a-z一-龥|]{1,32}",
    ) {
        let mut ui = Ui::new(Snapshot::default());
        let args = serde_json::json!({
            "title": title, "acceptance": acceptance,
        });
        let command = ui.task_control_action("agent.task.create", &args)
            .unwrap().unwrap();
        let Command::CreateTask {
            title: actual_title, acceptance: actual_acceptance, ..
        } = command else { panic!("动作须创建原始任务") };
        prop_assert_eq!(actual_title, title);
        prop_assert_eq!(actual_acceptance, acceptance);
        let mut invalid = args;
        invalid["unrecognized"] = serde_json::Value::Bool(true);
        prop_assert!(ui.task_control_action(
            "agent.task.create", &invalid,
        ).is_err());
    }

    #[test]
    fn explicit_stop_keeps_reason_and_evidence(
        task in 1u64..1000,
        reason in "[a-z一-龥]{1,24}",
        evidence in "[a-z一-龥|]{1,24}",
    ) {
        let mut ui = fixture(task, 0);
        for kind in ["blocked", "failed"] {
            let text = format!(
                "/stop-task {task} {kind} {reason}|{evidence}",
            );
            let Command::StopTask {
                blocked, reason: actual, evidence: proof, ..
            } = ui.command(text).unwrap().unwrap()
                else { panic!("退出须有明确结构化事实") };
            prop_assert_eq!(blocked, kind == "blocked");
            prop_assert_eq!(&actual, &reason);
            prop_assert_eq!(&proof, &evidence);
        }
    }
}
