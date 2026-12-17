use super::*;
use crate::{AgentSettings, Application, DemoModel, Journal, Message, Model};
use crate::{
    ProjectIdentity, RecoveryState, Session, Tools, start_in_application,
};
use magumu_session_api::components::tui_refresh::{
    INTERFACE, TuiRefreshClient,
};
use std::{cell::Cell, collections::BTreeMap, rc::Rc};

#[tokio::test]
async fn full_exports_add_only_retained_sessions_without_warming_the_actor() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for workers in [0, 1] {
                check_exports(workers).await;
            }
        })
        .await;
}

async fn check_exports(workers: usize) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("journal.jsonl");
    let (mut journal, mut snapshot) = Journal::open(&path).unwrap();
    let cold = 7;
    let messages = vec![Message::text("user", "retained history")];
    snapshot.next_id = cold + 1;
    snapshot
        .sessions
        .insert(cold, session(cold, messages.clone()));
    crate::journal::register_appended_sources(&mut snapshot).unwrap();
    journal.append(&snapshot).unwrap();
    drop(journal);
    let (journal, snapshot) = Journal::open_referenced(&path).unwrap();
    assert!(journal.retained_sessions().contains(&cold));
    assert!(!snapshot.sessions.contains_key(&cold));

    let app = Application::new();
    app.start().await.unwrap();
    if workers > 0 {
        app.configure_execution(composition_host::ExecutionSettings {
            workers,
            ..Default::default()
        })
        .await
        .unwrap();
    }
    let client = start_in_application(
        app.clone(),
        AgentSettings::demo(),
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        Tools::in_application(app.clone()),
        journal,
        snapshot,
    )
    .unwrap()
    .runtime;
    let live = client.snapshot().await.unwrap();
    let confirmed = client.durable_snapshot().await.unwrap();
    let durable = Journal::read_latest(&path).unwrap();
    assert_eq!(confirmed.sequence, durable.sequence);
    assert_eq!(confirmed.sequence, live.sequence);
    assert_eq!(live.sessions[&cold].messages, messages);
    assert_eq!(confirmed.sessions[&cold].messages, messages);
    let maintenance = client.durable_actor_snapshot().await.unwrap();
    assert_eq!(maintenance.sequence, confirmed.sequence);
    assert!(!maintenance.sessions.contains_key(&cold));

    let scope = app
        .scope_root("cold-display.test", vec![INTERFACE.into()])
        .await
        .unwrap();
    let refresh = TuiRefreshClient::new(
        scope.require(INTERFACE).await.unwrap(),
        scope.context(),
    )
    .unwrap()
    .refresh()
    .await
    .unwrap()
    .unwrap();
    assert_eq!(refresh.sequence, live.sequence);
    assert!(!refresh.sessions.contains_key(&cold));
    assert!(
        !client
            .capture_snapshot(crate::coordinator::Input::Snapshot)
            .await
            .unwrap()
            .sessions
            .contains_key(&cold)
    );
    scope.close().await.unwrap();
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn promotion_during_export_discards_the_stale_capture() {
    let captures = Cell::new(0);
    let loaded = Cell::new(0);
    let exported = assemble(
        async || {
            Ok(if captures.get() == 0 {
                vec![7, 8]
            } else {
                vec![7]
            })
        },
        async || {
            captures.set(captures.get() + 1);
            let mut snapshot = Snapshot {
                sequence: captures.get(),
                ..Default::default()
            };
            if snapshot.sequence == 2 {
                snapshot
                    .sessions
                    .insert(7, session(7, vec![Message::text("user", "live")]));
            }
            Ok(snapshot.into())
        },
        |id| {
            loaded.set(loaded.get() + 1);
            std::future::ready(Ok((id == 7)
                .then(|| session(7, vec![Message::text("user", "cold")]))))
        },
    )
    .await
    .unwrap()
    .snapshot;
    assert_eq!(exported.sequence, 2);
    assert_eq!(loaded.get(), 2);
    assert_eq!(exported.sessions.len(), 1);
    assert_eq!(
        exported.sessions[&7].messages,
        vec![Message::text("user", "live")]
    );
}

pub(super) fn session(id: crate::Id, messages: Vec<Message>) -> Session {
    Session {
        id,
        messages,
        summaries: vec![],
        context_tokens: 0,
        context_revision: 0,
        recovery: RecoveryState {
            project: ProjectIdentity {
                id: "session-export".into(),
            },
            ..Default::default()
        },
    }
}
