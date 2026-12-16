use super::*;
use crate::{Application, Journal, Message, ProjectIdentity, RecoveryState};
use proptest::prelude::*;

async fn check_managed_load(text: String) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("journal.jsonl");
    let (storage, mut snapshot) = Journal::open(&path).unwrap();
    let application = Application::new();
    application.start().await.unwrap();
    let writer = super::super::install(&application, storage).await.unwrap();
    let id = 7;
    snapshot.sequence = 1;
    let run = id + 1;
    snapshot.next_id = run + 1;
    let mut message = Message::text("user", text);
    message.run = Some(run);
    snapshot.sessions.insert(
        id,
        Session {
            id,
            messages: vec![message],
            summaries: vec![],
            context_tokens: 4,
            context_revision: 2,
            recovery: RecoveryState {
                project: ProjectIdentity {
                    id: "session-load".into(),
                },
                ..Default::default()
            },
        },
    );
    crate::journal::register_appended_sources(&mut snapshot).unwrap();
    writer.append(&snapshot).await.unwrap();

    let denied = application.scope_root("no-journal", vec![]).await.unwrap();
    assert!(matches!(
        load_session(&denied.context(), id).await,
        Err(Error::Protocol(_))
    ));
    denied.close().await.unwrap();
    let reader = application
        .scope_root("session-load", vec![INTERFACE.into()])
        .await
        .unwrap();
    let caller = reader.context();
    let object = caller.require_object(INTERFACE).await.unwrap();
    let client = SessionLoadClient::new(object, caller.clone()).unwrap();
    assert_eq!(client.locate_legacy_run(run).await.unwrap(), Ok(Some(id)));
    assert_eq!(
        client.locate_legacy_run(snapshot.next_id).await.unwrap(),
        Ok(None)
    );
    assert_eq!(
        application.provider(INTERFACE).await.unwrap(),
        application.provider(super::super::STORAGE).await.unwrap(),
    );
    let expected = Journal::read_latest(&path).unwrap();
    let loaded = load_session(&caller, id).await.unwrap();
    assert_eq!(
        serde_json::to_vec(&loaded).unwrap(),
        serde_json::to_vec(&expected.sessions[&id]).unwrap()
    );
    let absent = snapshot.next_id;
    assert!(matches!(
        load_session(&caller, absent).await,
        Err(Error::Unknown(message)) if message == format!("会话 {absent}")
    ));

    application.shutdown().await.unwrap();
    assert!(matches!(
        load_session(&caller, id).await,
        Err(Error::Protocol(_))
    ));
    assert_eq!(application.executor().live_endpoints(), 0);
    drop(Journal::open(&path).unwrap());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4))]
    #[test]
    fn managed_session_load_preserves_bytes_and_rejects_retired_owner(
        text in "[a-z中🙂]{1,64}",
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(check_managed_load(text)));
    }
}
