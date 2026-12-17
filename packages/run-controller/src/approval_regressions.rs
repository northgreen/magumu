//! 固定调度顺序复现权限预算与自动批准来源丢失，避免依赖运行时抢占。
#[path = "approval_regressions/handoff.rs"]
mod handoff;
#[path = "approval_regressions/role_properties.rs"]
mod role_properties;
use crate::coordinator::{Control, Engine};
use crate::permission::*;
use crate::runner::{Authorization, WorkerEvent};
use crate::*;
use serde_json::json;
use std::collections::BTreeMap;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

pub(crate) fn fixture(
    root: &std::path::Path,
) -> (Engine, ToolSpec, Vec<Registration>) {
    let config = AgentSettings::demo();
    let tools = Tools::default();
    let registrations = tools.builtins().unwrap();
    let spec = tools
        .snapshot()
        .into_iter()
        .find(|s| s.name == "fs.patch")
        .unwrap();
    // 客户端只提供所属Application；本测试直接驱动独立单写者，无模型任务。
    let client = start(
        config.clone(),
        BTreeMap::new(),
        tools.clone(),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap()
    .runtime;
    let application = client.application();
    let mut snapshot = Snapshot {
        next_id: 10,
        roles: config
            .roles
            .iter()
            .map(|r| (r.name.clone(), r.clone()))
            .collect(),
        ..Snapshot::default()
    };
    snapshot.agents.insert(
        1,
        Agent {
            backend: None,
            id: 1,
            name: "test".into(),
            role: "implementer".into(),
            model: "test".into(),
            workspace: root.into(),
            session: 4,
            current: Some(2),
            queue: vec![],
            revision: 0,
            enabled: true,
        },
    );
    snapshot.tasks.insert(
        2,
        Task {
            budget: TaskBudget::default().freeze(Some(32)).unwrap(),
            usage: TaskUsage::default(),
            completion: None,
            acceptance: String::new(),
            parent: None,
            dependencies: vec![],
            execution: Execution {
                id: 2,
                title: "test".into(),
                assigned: Some(1),
                state: TaskState::Running,
                revision: 0,
                lease: 1,
                attempts: vec![3],
                result: None,
                error: None,
                authority: None,
                ceiling: None,
                handoff_ceilings: Default::default(),
                blocks: vec![],
            },
        },
    );
    snapshot.runs.insert(
        3,
        Run {
            id: 3,
            agent: 1,
            task: 2,
            subject: ExecutionSubject::Task(2),
            lease: 1,
            state: RunState::ExecutingTools,
            prompt: String::new(),
            tools: vec![spec.clone()],
            text: String::new(),
            error: None,
            steps: 0,
            input_tokens: 0,
            output_tokens: 0,
            requests: vec![],
        },
    );
    let (events, _) = tokio::sync::broadcast::channel(16);
    let selection = crate::capability::Directory::new(&[])
        .unwrap()
        .resolve(&config.roles[0])
        .unwrap();
    let engine = Engine {
        mail_trigger_active: false,
        durable_history: false,
        retained_runs: None,
        queued_message_bases: None,
        queued_source_heads: BTreeMap::new(),
        confirmed_source_heads: BTreeMap::new(),
        agent_compression: BTreeMap::new(),
        startup_held: false,
        instructions_required: false,
        instruction_releases: Default::default(),
        model_prompts: crate::runtime_prompt::model_layers(&config),
        runtime_prompt: crate::runtime_prompt::RuntimePrompt::at(
            std::time::UNIX_EPOCH,
        ),
        role_prompts: snapshot
            .roles
            .iter()
            .map(|(name, role)| {
                (name.clone(), PromptInstructions::for_role(role))
            })
            .collect(),
        child_answers: BTreeMap::new(),
        btw_pending: BTreeMap::new(),
        btw_closing: Default::default(),
        capabilities: crate::capability::Directory::new(&[]).unwrap(),
        _resource_registrations: vec![],
        knowledge: None,
        historians: BTreeMap::new(),
        permission_matcher: PolicyMatcher::compile(
            &snapshot.approval,
            &config.permissions,
        )
        .unwrap(),
        approval_matcher: crate::approval::ApprovalMatcher::compile(
            &snapshot.approval,
            &snapshot.agents,
        )
        .unwrap(),
        auto_grants: BTreeMap::new(),
        lifecycle_waiters: BTreeMap::new(),
        cleanup_failures: BTreeMap::new(),
        waiting_approvals: BTreeMap::new(),
        writer: None,
        writer_task: None,
        commits: BTreeMap::new(),
        deferred_workers: vec![],
        finalizing: false,
        snapshot,
        config,
        models: BTreeMap::new(),
        available_models: vec![],
        tools,
        journal: None,
        checkpoints: vec![],
        outgoing: vec![],
        confirmations: vec![],
        client,
        events,
        controls: BTreeMap::from([(
            3,
            Control {
                mail: vec![],
                context_materialization: None,
                request: None,
                input_closed: false,
                completion: None,
                stop: CancellationToken::new(),
                generations: Default::default(),
                selection,
                cancel: CancellationToken::new(),
                pause: false,
                handoff: None,
                knowledge_visible: vec![],
            },
        )]),
        answers: BTreeMap::new(),
        stopping: false,
        stop_waiters: vec![],
        lua: LuaTools::in_application(application).unwrap(),
        registrations: BTreeMap::new(),
        storage_error: None,
    };
    (engine, spec, registrations)
}

#[tokio::test]
async fn clear_rejects_late_old_run_facts_without_touching_either_session() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) = fixture(root.path());
            engine.controls.clear();
            engine.snapshot.agents.get_mut(&1).unwrap().current = None;
            engine.snapshot.runs.get_mut(&3).unwrap().state =
                RunState::Completed;
            engine.snapshot.sessions.insert(
                4,
                Session {
                    id: 4,
                    messages: vec![Message::text("user", "ARCHIVED_ORIGINAL")],
                    recovery: Default::default(),
                    summaries: vec![],
                    context_tokens: 0,
                    context_revision: 1,
                },
            );
            let new = engine.clear_session(1).await.unwrap();
            assert_ne!(new, 4);
            let before = serde_json::to_value(&engine.snapshot).unwrap();
            for event in [
                WorkerEvent::Delta {
                    run: 3,
                    text: "LATE_OLD_TEXT".into(),
                },
                WorkerEvent::Messages {
                    run: 3,
                    messages: vec![Message::text(
                        "assistant",
                        "LATE_OLD_MESSAGE",
                    )],
                },
                WorkerEvent::Phase {
                    run: 3,
                    state: RunState::Generating,
                },
            ] {
                engine.worker(event);
            }
            assert_eq!(serde_json::to_value(&engine.snapshot).unwrap(), before);
            assert_eq!(engine.snapshot.run_sessions[&3], 4);
            engine.client.snapshot().await.unwrap();
            engine.client.application().shutdown().await.unwrap();
        })
        .await;
}
fn authorize(
    engine: &mut Engine,
    spec: &ToolSpec,
    call: &ToolCall,
    approved: bool,
) -> Result<Authorization> {
    let (reply, mut result) = oneshot::channel();
    engine.worker(WorkerEvent::Authorize {
        run: 3,
        spec: spec.clone(),
        call: call.clone(),
        approved,
        catalog: None,
        reply,
    });
    flush(engine);
    result.try_recv().unwrap()
}
fn flush(engine: &mut Engine) {
    for confirm in std::mem::take(&mut engine.confirmations) {
        confirm(None);
    }
}
fn call(replacement: &str) -> ToolCall {
    ToolCall {
        id: "patch".into(),
        name: "fs.patch".into(),
        arguments: json!({"path":"proof", "expected":"before", "replacement":replacement}),
    }
}
fn rule(effect: Effect, condition: Option<Condition>) -> Rule {
    Rule {
        id: "regression".into(),
        tool: "fs.patch".into(),
        effect,
        condition,
    }
}
fn run_effect_if_allowed(
    result: &Result<Authorization>,
    root: &std::path::Path,
) {
    if matches!(result, Ok(Authorization::Allowed)) {
        std::fs::write(root.join("proof"), "effect").unwrap();
    }
}
#[test]
fn regex_budget_boundary_is_an_error_for_allow_and_deny_groups() {
    let root = std::path::Path::new("/tmp");
    for effect in [Effect::ConditionalAllow, Effect::ConditionalDeny] {
        for any in [false, true] {
            let fields = vec![Field {
                path: vec!["arguments".into(), "replacement".into()],
                normalize_path: false,
                test: FieldTest::Regex("^blocked".into()),
            }];
            let condition = if any {
                Condition::Any(fields)
            } else {
                Condition::All(fields)
            };
            let compiled = CompiledRules::compile(&[
                Rule {
                    id: "fallback".into(),
                    ..rule(Effect::Allow, None)
                },
                rule(effect.clone(), Some(condition)),
            ])
            .unwrap();
            let boundary = format!("blocked{}", "x".repeat(8192 - 7));
            let input = json!({"arguments":{"replacement":boundary}});
            let matched =
                compiled.matches("fs.patch", &input, root).unwrap().unwrap();
            assert_eq!(matched.denied, effect == Effect::ConditionalDeny);
            for prefix in ["blocked", "safe"] {
                let input = json!({
                    "arguments":{"replacement":format!("{prefix}{}", "x".repeat(8192))},
                });
                assert!(matches!(
                    compiled.matches("fs.patch", &input, root),
                    Err(Error::InvalidArguments(_))
                ));
            }
        }
    }
}
#[tokio::test]
async fn regex_budget_rejects_admission_even_with_yolo() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            std::fs::write(root.path().join("proof"), "before").unwrap();
            let (mut engine, spec, _registrations) = fixture(root.path());
            engine.set_yolo(ApprovalScope::Workspace, true).unwrap();
            engine
                .replace_permissions(
                    ApprovalScope::Agent(1),
                    vec![rule(
                        Effect::ConditionalDeny,
                        Some(Condition::All(vec![Field {
                            path: vec![
                                "arguments".into(),
                                "replacement".into(),
                            ],
                            normalize_path: false,
                            test: FieldTest::Regex("^blocked".into()),
                        }])),
                    )],
                )
                .unwrap();
            let result = authorize(
                &mut engine,
                &spec,
                &call(&format!("blocked{}", "x".repeat(8192))),
                false,
            );
            run_effect_if_allowed(&result, root.path());
            assert!(
                matches!(result, Err(Error::InvalidArguments(_))),
                "超限必须返回显式参数预算错误，不能落入YOLO允许"
            );
            assert_eq!(
                std::fs::read_to_string(root.path().join("proof")).unwrap(),
                "before"
            );
        })
        .await;
}
#[tokio::test]
async fn policy_wake_then_revoke_rejects_approved_as_stale() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            std::fs::write(root.path().join("proof"), "before").unwrap();
            let (mut engine, spec, _registrations) = fixture(root.path());
            let request = call("after");
            let Ok(Authorization::Wait(mut answer)) =
                authorize(&mut engine, &spec, &request, false)
            else {
                panic!("初始调用必须等待人工批准");
            };
            engine
                .replace_permissions(ApprovalScope::Agent(1), vec![rule(Effect::Allow, None)])
                .unwrap();
            let granted_revision = engine.snapshot.approval.revision;
            // 固定在Worker消费答案之前撤销；不通过sleep或调度竞速制造窗口。
            engine
                .replace_permissions(ApprovalScope::Agent(1), vec![])
                .unwrap();
            flush(&mut engine);
            assert!(matches!(
                answer.try_recv().unwrap().unwrap(),
                crate::components::policy::Answer::Approval { allowed: true }
            ));
            let result = authorize(&mut engine, &spec, &request, true);
            run_effect_if_allowed(&result, root.path());
            assert!(
                matches!(
                    result,
                    Err(Error::PermissionRejected(PermissionDenied {
                        kind: DenialKind::Stale,
                        ..
                    }))
                ),
                "已撤销的规则批准必须保持自动来源并返回Stale"
            );
            assert!(matches!(engine.auto_grants.get(&(3, request.id)),
            Some(ApprovalSource::Policy { source, rule: Some(id), revision })
                if source == "agent" && id == "regression" && *revision == granted_revision));
            assert_eq!(
                std::fs::read_to_string(root.path().join("proof")).unwrap(),
                "before"
            );
        })
        .await;
}
