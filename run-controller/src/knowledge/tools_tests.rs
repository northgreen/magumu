//! Note作用域不能因数字ID复用串会话，默认来源只取当前会话。
use super::super::authority_tests::{fixture, project};
use super::*;

#[test]
fn note_pages_and_batch_get_preserve_scope_and_do_not_lose_entries() {
    let runtime =
        KnowledgeRuntime::open(Path::new(":memory:"), project()).unwrap();
    let (agent, session, task, snapshot) = fixture();
    runtime.ingest(&snapshot).unwrap();
    let principal = principal(&agent, &task);
    let scope = note_scope(&agent, &session);
    let fallback = fallback_source(&runtime, &session).unwrap();
    let mut ids = Vec::new();
    for index in 0..3 {
        let result = execute(
            &runtime,
            &principal,
            &scope,
            fallback.clone(),
            "ctx_note",
            json!({"action":"write", "content":format!("note {index}")}),
        )
        .unwrap();
        ids.push(result["entry"]["id"].as_u64().unwrap());
    }
    let page = execute(
        &runtime,
        &principal,
        &scope,
        None,
        "ctx_note",
        json!({"action":"read", "limit":2}),
    )
    .unwrap();
    assert_eq!(page["total"], 3);
    assert_eq!(page["entries"].as_array().unwrap().len(), 2);
    assert_eq!(page["next_offset"], 2);
    let last = execute(
        &runtime,
        &principal,
        &scope,
        None,
        "ctx_note",
        json!({"action":"read", "offset":2, "limit":2}),
    )
    .unwrap();
    assert_eq!(last["entries"].as_array().unwrap().len(), 1);
    assert_eq!(last["next_offset"], Value::Null);
    let batch = execute(
        &runtime,
        &principal,
        &scope,
        None,
        "ctx_note",
        json!({"action":"get", "ids":[ids[2], ids[0]]}),
    )
    .unwrap();
    assert_eq!(batch["entries"][0]["id"], ids[2]);
    assert_eq!(batch["entries"][1]["id"], ids[0]);
    assert!(
        execute(
            &runtime,
            &principal,
            "other-session",
            None,
            "ctx_note",
            json!({"action":"get", "ids":ids})
        )
        .is_err()
    );
    assert!(
        execute(
            &runtime,
            &principal,
            &scope,
            None,
            "ctx_note",
            json!({"action":"get", "ids":[ids[0], ids[0]]})
        )
        .is_err()
    );
}

#[test]
fn reused_numeric_session_ids_do_not_share_notes_or_default_evidence() {
    let runtime =
        KnowledgeRuntime::open(Path::new(":memory:"), project()).unwrap();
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
fn note_filters_regex_and_batch_mutations_preserve_cas_and_scope() {
    let runtime =
        KnowledgeRuntime::open(Path::new(":memory:"), project()).unwrap();
    let (agent, session, task, snapshot) = fixture();
    runtime.ingest(&snapshot).unwrap();
    let principal = principal(&agent, &task);
    let scope = note_scope(&agent, &session);
    let fallback = fallback_source(&runtime, &session).unwrap();
    let mut ids = Vec::new();
    for content in ["note 甲", "note 乙", "other"] {
        let output = execute(
            &runtime,
            &principal,
            &scope,
            fallback.clone(),
            "ctx_note",
            json!({"action":"write","content":content}),
        )
        .unwrap();
        ids.push(output["entry"]["id"].as_u64().unwrap());
    }
    let read =
        |args| execute(&runtime, &principal, &scope, None, "ctx_note", args);
    let page = read(json!({"action":"read", "filter":"active",
        "pattern":"^note [甲乙]$", "offset":1, "limit":1}))
    .unwrap();
    assert_eq!(page["total"], 2);
    assert_eq!(page["entries"][0]["id"], ids[1]);
    assert!(read(json!({"action":"read","pattern":"["})).is_err());
    assert!(
        read(json!({"action":"read","filter":"active",
        "state":"pending"}))
        .is_err()
    );
    let stale = read(json!({"action":"dismiss", "targets":[
        {"id":ids[0], "revision":1}, {"id":ids[1], "revision":2}
    ]}));
    assert_eq!(
        stale.unwrap_err(),
        Error::Knowledge(knowledge::Error::Conflict)
    );
    assert_eq!(runtime.store.get(&principal, ids[0]).unwrap().revision, 1);
    assert!(
        read(json!({"action":"dismiss","targets":[{"id":ids[0]}]})).is_err()
    );
    let dismissed = read(json!({"action":"dismiss", "targets":[
        {"id":ids[0], "revision":1}, {"id":ids[1], "revision":1}
    ]}))
    .unwrap();
    assert_eq!(dismissed["entries"][0]["revision"], 2);
    let page = read(json!({"action":"read", "filter":"dismissed"})).unwrap();
    assert_eq!(page["total"], 2);
    assert_eq!(page["entries"][0]["content"], "note 甲");
    assert!(
        execute(
            &runtime,
            &principal,
            "other-session",
            None,
            "ctx_note",
            json!({"action":"dismiss","targets":[{"id":ids[2],"revision":1}]})
        )
        .is_err()
    );
    assert_eq!(runtime.store.get(&principal, ids[2]).unwrap().revision, 1);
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
        assert!(
            crate::schema::validate(&spec.input, &json!({"action":foreign}))
                .is_err()
        );
    }
}
