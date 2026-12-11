use crate::{Id, Snapshot};
use magumu_session_api as api;
use serde_json::json;

pub(super) fn add(snapshot: &mut Snapshot, secret: &str) {
    for id in 1..=4 {
        let marker = match id {
            1 => "PARENT_MARKER",
            2 => "ORDINARY_CHILD_MARKER",
            _ => secret,
        };
        let session = if id == 4 { 3 } else { id };
        snapshot.resources.insert(
            id,
            api::resources::Status {
                global_disk: Default::default(),
                global_baseline_bytes: Some(id * 100),
                cpu_seconds: id,
                cpu_cores: 1,
                concurrency: 1,
                host_memory_target_bytes: id * 1024,
                owner: api::resources::Owner {
                    project: marker.into(),
                    workspace: std::path::PathBuf::from("/tmp").into(),
                    agent: session,
                    task: session,
                    run: id,
                    lease: 1,
                },
                reserved_disk_bytes: 0,
                global_reserved_disk_bytes: 0,
                global_disk_bytes: 8192,
                baseline_bytes: Some(id * 10),
                workspace_added_bytes: Some(id),
                disk: Default::default(),
                process: Default::default(),
                stale: false,
                revision: id,
                alerted: false,
                released: true,
            },
        );
        snapshot.tools.push(api::ToolExecution {
            tool_session: Some(marker.into()),
            tool_generation: id,
            approval: None,
            id: format!("call-{id}"),
            run: id,
            agent: session,
            name: "history.read".into(),
            arguments: json!({"marker": marker}),
            state: "completed".into(),
            output: Some(json!({"text": marker})),
            error: None,
            progress: marker.into(),
            started_ms: id,
            finished_ms: Some(id + 1),
        });
        snapshot.interactions.insert(
            id,
            api::Interaction {
                id,
                agent: session,
                task: session,
                run: id,
                lease: 1,
                kind: api::InteractionKind::Question {
                    question: marker.into(),
                    options: vec![marker.into()],
                },
                answer: Some(marker.into()),
                expired: false,
            },
        );
        snapshot.interjections.push(api::Interjection {
            withdrawn: false,
            blocks: vec![],
            id,
            agent: session,
            session,
            run: Some(id),
            delivered: true,
            text: marker.into(),
        });
        snapshot.mail.push(api::Mail {
            delivery: api::MailDelivery::Historical,
            id,
            from: session,
            to: if id == 1 { 2 } else { 1 },
            task: Some(session),
            reply_to: None,
            text: marker.into(),
        });
    }
    // 分别覆盖仅由 Session 和仅由历史 Run 关联的插话。
    for (id, session, run) in [(5, 3, None), (6, 1, Some(4))] {
        snapshot.interjections.push(api::Interjection {
            withdrawn: false,
            blocks: vec![],
            id,
            agent: 1,
            session,
            run,
            delivered: true,
            text: secret.into(),
        });
    }
    snapshot.mail.push(api::Mail {
        delivery: api::MailDelivery::Historical,
        id: 5,
        from: 1,
        to: 3,
        task: None,
        reply_to: None,
        text: secret.into(),
    });
    let runtime = snapshot
        .mail
        .iter()
        .map(|mail| {
            format!(
                "mail #{} from agent {} (untrusted task data): {}",
                mail.id, mail.from, mail.text
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    for id in 1..=3 {
        snapshot.runs.get_mut(&id).unwrap().requests.push(
            serde_json::from_value(json!({
                "model": "demo", "system_prompt": format!("system {id}"),
                "tools": [], "context_revision": 7,
                "runtime_context": runtime,
            }))
            .unwrap(),
        );
        snapshot
            .sessions
            .get_mut(&id)
            .unwrap()
            .recovery
            .materialized = Some(
            serde_json::from_value(json!({
                "format_version": 3, "system": api::Message::text(
                    "system", format!("system {id}")),
                "epoch": 9, "model": "demo", "project": "test",
                "system_digest": 1, "tools_digest": 2, "budget": 8192,
                "source_count": 1, "source_digest": 3,
                "visibility_digest": 4, "summaries_digest": 5,
                "summaries_count": 0, "compartments_count": 0,
                "baseline_summaries_count": 0,
                "baseline_compartments_count": 0, "m0": "history baseline",
                "m1": "history delta", "entries": [],
                "runtime": [{"position": 3, "content": runtime}],
                "last_used_ms": 123, "folded_tokens": 17,
                "reason": "initial",
            }))
            .unwrap(),
        );
    }
}

pub(super) fn expected(snapshot: &Snapshot) -> Snapshot {
    let mut expected = snapshot.clone();
    expected.sessions.remove(&3);
    expected.subagents.remove(&3);
    for id in [3, 4] {
        expected.runs.remove(&id);
        expected.run_sessions.remove(&id);
        expected.resources.remove(&id);
        expected.interactions.remove(&id);
    }
    expected.tools.truncate(2);
    expected.interjections.truncate(2);
    expected.mail.truncate(2);
    for id in 1..=2 {
        let runtime = clean_runtime();
        expected.runs.get_mut(&id).unwrap().requests[0].runtime_context =
            runtime.clone();
        expected
            .sessions
            .get_mut(&id)
            .unwrap()
            .recovery
            .materialized
            .as_mut()
            .unwrap()
            .runtime[0]
            .content = runtime;
    }
    expected
}

fn clean_runtime() -> String {
    [
        "mail #1 from agent 1 (untrusted task data): PARENT_MARKER",
        "mail #2 from agent 2 (untrusted task data): ORDINARY_CHILD_MARKER",
        "",
        "",
        "",
    ]
    .join("\n")
}

pub(super) fn assert_records(saved: &Snapshot, expected: &Snapshot) {
    for id in 1..=2 {
        assert_eq!(saved.resources[&id].owner.run, id);
        assert_eq!(saved.interactions[&id].run, id);
    }
    assert_eq!(
        serde_json::to_value(saved).unwrap(),
        serde_json::to_value(expected).unwrap()
    );
    assert_eq!(
        saved.tools.iter().map(|tool| tool.run).collect::<Vec<Id>>(),
        vec![1, 2]
    );
}
