//! Note作用域不能因数字ID复用串会话，默认来源只取当前会话。
use super::super::authority_tests::{fixture, project};
use super::*;

#[test]
fn reused_numeric_session_ids_do_not_share_notes_or_default_evidence() {
    let runtime = KnowledgeRuntime::open(Path::new(":memory:"), project()).unwrap();
    let (agent, mut current, task, mut snapshot) = fixture();
    let mut old = current.clone();
    old.id = 42;
    old.recovery = RecoveryState {
        project: ProjectIdentity {
            id: "old-generation".into(),
        },
        next_message: 9000,
        ..Default::default()
    };
    synchronize(&mut old).unwrap();
    // 同一owner的旧消息稳定ID更大，仍不能充当当前会话默认来源。
    snapshot.agents.get_mut(&1).unwrap().session = old.id;
    snapshot.sessions = BTreeMap::from([(old.id, old.clone())]);
    runtime.ingest(&snapshot).unwrap();
    snapshot.agents.get_mut(&1).unwrap().session = current.id;
    snapshot.sessions = BTreeMap::from([(current.id, current.clone())]);
    runtime.ingest(&snapshot).unwrap();
    let principal = principal(&agent, &task);
    let scope = note_scope(&agent, &current);
    let fallback = fallback_source(&runtime, &current).unwrap();
    assert_eq!(
        fallback,
        Some(
            runtime
                .source(&current.recovery.sources.last().unwrap().reference,)
                .unwrap()
        )
    );
    let written = execute(
        &runtime,
        &principal,
        &scope,
        fallback.clone(),
        "ctx_note",
        json!({"action":"write", "content":"当前代次note"}),
    )
    .unwrap();
    assert_eq!(written["entry"]["sources"], json!([fallback.unwrap()]));
    // 数字session和agent均未改变，仅持久会话ProjectIdentity不同。
    current.recovery.project.id = "new-generation".into();
    let next_scope = note_scope(&agent, &current);
    assert_ne!(scope, next_scope);
    let entries = execute(
        &runtime,
        &principal,
        &next_scope,
        None,
        "ctx_note",
        json!({"action":"read"}),
    )
    .unwrap();
    assert_eq!(entries["entries"], json!([]));
    assert_eq!(
        execute(
            &runtime,
            &principal,
            &next_scope,
            None,
            "ctx_note",
            json!({"action":"get", "id":written["entry"]["id"]})
        )
        .unwrap_err(),
        Error::Knowledge(knowledge::Error::Denied)
    );
    assert!(
        execute(
            &runtime,
            &principal,
            &scope,
            None,
            "ctx_note",
            json!({"action":"write", "content":"缺当前证据"})
        )
        .is_err()
    );
}

#[test]
fn schemas_separate_actions_and_reject_principal_injection() {
    for spec in specs() {
        assert_eq!(spec.permission, Permission::Read);
        assert!(
            crate::schema::validate(
                &spec.input,
                &json!({
                    "action":"read", "principal":"maintenance"
                })
            )
            .is_err()
        );
        let foreign = if spec.name == "ctx_memory" {
            "dismiss"
        } else {
            "merge"
        };
        assert!(crate::schema::validate(&spec.input, &json!({"action":foreign})).is_err());
    }
}
