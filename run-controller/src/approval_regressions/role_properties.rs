//! 生成实时父角色、子角色与冻结 ceiling 的交集，独立计算期望。
use super::*;
use proptest::prelude::*;

fn generated_rules(effect: u8) -> Vec<Rule> {
    match effect {
        1 => vec![rule(Effect::Allow, None)],
        2 => vec![rule(Effect::Deny, None)],
        _ => vec![],
    }
}

fn bind_agent(rules: &mut [Rule], effect: u8, enabled: bool) {
    if enabled && let Some(rule) = rules.first_mut() {
        rule.effect = if effect == 2 {
            Effect::ConditionalDeny
        } else {
            Effect::ConditionalAllow
        };
        rule.condition = Some(Condition::All(vec![Field {
            path: vec!["agent".into()],
            normalize_path: false,
            test: FieldTest::Eq(Scalar::Unsigned(5)),
        }]));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]
    #[test]
    fn live_parent_child_and_frozen_ceiling_are_intersected(
        effects in prop::array::uniform3(0_u8..3),
        confirms in prop::array::uniform3(any::<bool>()),
        yolo in any::<bool>(),
        parent_metadata in any::<bool>(),
        handoff in any::<bool>(),
    ) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(tokio::task::LocalSet::new().run_until(scenario(
                effects, confirms, yolo, parent_metadata, handoff,
            )));
    }
}

async fn scenario(
    effects: [u8; 3],
    confirms: [bool; 3],
    yolo: bool,
    parent_metadata: bool,
    handoff: bool,
) {
    let [child, parent, frozen] = effects;
    let root = tempfile::tempdir().unwrap();
    let (mut engine, spec, _registrations) = fixture(root.path());
    let mut parent_role = engine.snapshot.roles["implementer"].clone();
    parent_role.name = "parent".into();
    parent_role.permissions = generated_rules(parent);
    parent_role.confirm_write = confirms[1];
    bind_agent(&mut parent_role.permissions, parent, parent_metadata);
    engine
        .snapshot
        .roles
        .insert("parent".into(), parent_role.clone());
    let mut parent_agent = engine.snapshot.agents[&1].clone();
    parent_agent.id = 5;
    parent_agent.role = "parent".into();
    engine.snapshot.agents.insert(5, parent_agent);
    let mut parent_task = engine.snapshot.tasks[&2].clone();
    parent_task.id = 6;
    parent_task.assigned = Some(5);
    engine.snapshot.tasks.insert(6, parent_task);
    let role = engine.snapshot.roles.get_mut("implementer").unwrap();
    role.permissions = generated_rules(child);
    role.confirm_write = confirms[0];
    parent_role.permissions = generated_rules(frozen);
    parent_role.confirm_write = confirms[2];
    bind_agent(
        &mut parent_role.permissions,
        frozen,
        handoff && parent_metadata,
    );
    let mut source_run = engine.snapshot.runs[&3].clone();
    source_run.id = 17;
    source_run.agent = 5;
    engine.snapshot.runs.insert(17, source_run);
    let task = engine.snapshot.tasks.get_mut(&2).unwrap();
    if handoff {
        task.handoff_ceilings.insert(17, parent_role);
    } else {
        task.parent = Some(6);
        task.ceiling = Some(parent_role);
    }
    engine.set_yolo(ApprovalScope::Workspace, yolo).unwrap();

    let decision = engine
        .permission_decision(3, &spec, &call("generated"))
        .unwrap();
    let denied = effects.contains(&2);
    let asks = effects
        .iter()
        .zip(confirms)
        .any(|(effect, confirm)| *effect == 0 && confirm);
    assert_eq!(matches!(decision, Decision::Deny(_)), denied);
    if !denied {
        assert_eq!(matches!(decision, Decision::Ask), asks);
    }
    let automatic = engine
        .automatic_permission_source(3, &spec, &call("generated"))
        .unwrap();
    if denied || (asks && !yolo) {
        assert!(automatic.is_none());
    }
    if !denied && asks && yolo {
        assert!(automatic.is_some());
    }
    engine.client.snapshot().await.unwrap();
    engine.client.application().shutdown().await.unwrap();
}

#[tokio::test]
async fn internal_ceiling_confirmation_uses_parent_run_owner() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for parent_yolo in [false, true] {
                for child_yolo in [false, true] {
                    for parent_confirm in [false, true] {
                        internal_ceiling_scenario(
                            parent_yolo,
                            child_yolo,
                            parent_confirm,
                        )
                        .await;
                    }
                }
            }
        })
        .await;
}

async fn internal_ceiling_scenario(
    parent_yolo: bool,
    child_yolo: bool,
    parent_confirm: bool,
) {
    let root = tempfile::tempdir().unwrap();
    let (mut engine, spec, _registrations) = fixture(root.path());
    let mut frozen = engine.snapshot.roles["implementer"].clone();
    frozen.permissions.clear();
    frozen.confirm_write = true;
    let mut child_role = frozen.clone();
    child_role.name = "child".into();
    child_role.confirm_write = false;
    engine.snapshot.roles.insert("child".into(), child_role);
    let parent = engine.snapshot.roles.get_mut("implementer").unwrap();
    parent.permissions.clear();
    parent.confirm_write = parent_confirm;

    let mut child = engine.snapshot.agents[&1].clone();
    child.id = 5;
    child.role = "child".into();
    child.current = Some(6);
    let mut execution = engine.snapshot.tasks[&2].execution.clone();
    execution.id = 6;
    execution.assigned = Some(5);
    execution.attempts = vec![7];
    execution.ceiling = Some(frozen);
    engine.snapshot.internal_executions.insert(6, execution);
    let mut run = engine.snapshot.runs[&3].clone();
    run.id = 7;
    run.agent = 5;
    run.task = 6;
    run.subject = ExecutionSubject::Subagent(6);
    engine.snapshot.runs.insert(7, run);
    engine.snapshot.subagents.insert(
        7,
        crate::subagent::Domain {
            read_only: false,
            parent_sources: vec![],
            max_steps: Some(4),
            parent_run: Some(3),
            owner_agent: None,
            owner_session: None,
            run: 7,
            task: 6,
            agent: child,
            depth: 1,
            drained: false,
        },
    );
    engine.set_yolo(ApprovalScope::Workspace, false).unwrap();
    engine
        .set_yolo(ApprovalScope::Agent(1), parent_yolo)
        .unwrap();
    engine
        .snapshot
        .approval
        .settings_mut(&ApprovalScope::Agent(5))
        .yolo = Some(child_yolo);

    assert!(matches!(
        engine
            .permission_decision(7, &spec, &call("internal"))
            .unwrap(),
        Decision::Ask
    ));
    let source = engine
        .automatic_permission_source(7, &spec, &call("internal"))
        .unwrap();
    assert_eq!(source.is_some(), parent_yolo);
    if let Some(source) = source {
        assert!(matches!(
            source,
            ApprovalSource::Yolo {
                scope: ApprovalScope::Agent(1)
            }
        ));
    }
    engine.client.snapshot().await.unwrap();
    engine.client.application().shutdown().await.unwrap();
}
