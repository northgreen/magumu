//! 持久记录兼容读取；运行时名义合同继续使用中立主体。
use super::{Failure, Record};
use crate::network_audit::TaggedId;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(untagged)]
enum StoredSubject {
    Tagged(TaggedId),
    Legacy(LegacySubject),
}
#[derive(Deserialize)]
enum LegacySubject {
    ConversationTurn(u64),
    Task(u64),
    Subagent(u64),
}
impl StoredSubject {
    fn into_tagged(self) -> TaggedId {
        let (tag, id) = match self {
            Self::Tagged(subject) => return subject,
            Self::Legacy(LegacySubject::ConversationTurn(id)) => {
                ("ConversationTurn", id)
            }
            Self::Legacy(LegacySubject::Task(id)) => ("Task", id),
            Self::Legacy(LegacySubject::Subagent(id)) => ("Subagent", id),
        };
        TaggedId {
            tag: tag.into(),
            id: id.to_string(),
        }
    }
}

pub(super) fn decode(bytes: &[u8]) -> Result<Record, Failure> {
    let mut value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| Failure::Storage)?;
    if let Some(subject) = value.pointer_mut("/start/correlation/subject")
        && !subject.is_null()
    {
        let stored: StoredSubject = serde_json::from_value(subject.take())
            .map_err(|_| Failure::Storage)?;
        *subject = serde_json::to_value(stored.into_tagged())
            .map_err(|_| Failure::Storage)?;
    }
    serde_json::from_value(value).map_err(|_| Failure::Storage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network_audit::{
        AuditLink, Outcome, Progress, Purpose, Settings, Start, store::Store,
    };
    use proptest::prelude::*;
    use serde_json::{Value, json};

    fn record(subject: Value) -> Value {
        json!({
            "id": 639,
            "started_ms": crate::now_ms(),
            "finished_ms": crate::now_ms(),
            "start": {
                "purpose": "chat", "route": "http",
                "correlation": {"subject": subject, "project": null,
                    "agent": 2, "task": null, "run": 4, "session": 1,
                    "request": 639, "attempt": 14},
                "sent_bytes": null
            },
            "outcome": "HttpRejected",
            "progress": Progress::default(),
            "gap": false,
            "retry": {"scheduled": false, "published": false, "delay_ms": 0}
        })
    }

    proptest! {
        #[test]
        fn stored_subjects_preserve_legacy_and_neutral_identity(
            tag in prop::sample::select(vec![
                "ConversationTurn", "Task", "Subagent"
            ]),
            id in any::<u64>(),
        ) {
            for subject in [
                json!({tag: id}),
                json!({"tag": tag, "id": id.to_string()}),
            ] {
                let bytes = serde_json::to_vec(&record(subject)).unwrap();
                let decoded = decode(&bytes).unwrap();
                let subject = decoded.start.correlation.subject.unwrap();
                prop_assert_eq!(subject.tag, tag);
                prop_assert_eq!(subject.id, id.to_string());
                prop_assert_eq!(decoded.id, 639);
                prop_assert_eq!(decoded.start.correlation.attempt, 14);
                prop_assert!(!decoded.retry.unwrap().scheduled);
            }
        }
    }

    #[test]
    fn invalid_subjects_and_broken_records_still_fail_restore() {
        for subject in [
            json!({"Unknown": 3}),
            json!({"ConversationTurn": "3"}),
            json!({"Task": -1}),
            json!({"Task": 3, "Subagent": 4}),
            json!({"tag": "Task", "id": "3", "extra": true}),
        ] {
            assert!(matches!(
                decode(&serde_json::to_vec(&record(subject)).unwrap()),
                Err(Failure::Storage)
            ));
        }
        assert!(matches!(decode(b"{broken"), Err(Failure::Storage)));
        let bytes = serde_json::to_vec(&record(Value::Null)).unwrap();
        assert!(decode(&bytes).unwrap().start.correlation.subject.is_none());
    }

    #[test]
    fn reopening_legacy_archive_keeps_original_and_accepts_new_records() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("639.json");
        let bytes = serde_json::to_vec(&record(json!({
            "ConversationTurn": 3
        })))
        .unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let mut store =
            Store::open(Settings::default(), Some(root.path().into()));
        assert_eq!(store.page(0, 10).unwrap().records.len(), 1);
        let id = store
            .begin(Start {
                purpose: Purpose::Responses,
                route: "http".into(),
                correlation: AuditLink::default(),
                sent_bytes: None,
            })
            .unwrap();
        assert_eq!(id, 640);
        store
            .finish(id, Outcome::Protocol, Progress::default())
            .unwrap();
        drop(store);
        let mut reopened =
            Store::open(Settings::default(), Some(root.path().into()));
        assert_eq!(reopened.page(0, 10).unwrap().records.len(), 2);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
}
