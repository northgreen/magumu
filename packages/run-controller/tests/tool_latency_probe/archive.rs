//! 临时 Journal 的独立冷会话夹具。
use super::wire::ProbeResult;
use magumu_run_controller::{Journal, Message, Session, Snapshot};
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::TestRunner;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::cell::RefCell;

const LIMIT: usize = 32 * 1024 * 1024;
const MESSAGE_LIMIT: usize = 64 * 1024;
thread_local! {
    static MARKER: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub(super) fn parse(raw: &str) -> ProbeResult<usize> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("archive.bytes: expected decimal digits".into());
    }
    let bytes = raw
        .parse::<usize>()
        .map_err(|e| format!("archive.bytes: {e}"))?;
    if bytes > LIMIT {
        return Err("archive.bytes: exceeds 32MiB".into());
    }
    Ok(bytes)
}

pub(super) fn configured_bytes() -> ProbeResult<usize> {
    match std::env::var("MAGUMU_PROBE_ARCHIVE_BYTES") {
        Ok(raw) => parse(&raw),
        Err(std::env::VarError::NotPresent) => Ok(0),
        Err(error) => Err(format!("archive.bytes: {error}")),
    }
}

fn random_ascii(bytes: usize, runner: &mut TestRunner) -> ProbeResult<String> {
    let values = proptest::collection::vec(b'a'..=b'z', bytes)
        .new_tree(runner)
        .map_err(|e| format!("archive.random: {e}"))?
        .current();
    String::from_utf8(values).map_err(|e| format!("archive.ascii: {e}"))
}

pub(super) struct Archive {
    session: Session,
    bytes: usize,
    sha256: String,
    marker: String,
}

impl Archive {
    pub(super) fn prepare(bytes: usize) -> ProbeResult<Option<Self>> {
        if bytes == 0 {
            return Ok(None);
        }
        if bytes > LIMIT {
            return Err("archive.generate: exceeds 32MiB".into());
        }
        let mut runner = TestRunner::default();
        let count = bytes.div_ceil(MESSAGE_LIMIT);
        let marker = random_ascii(32.min(bytes / count), &mut runner)?;
        let mut messages = Vec::with_capacity(count);
        let mut digest = Sha256::new();
        for index in 0..count {
            let size = bytes / count + usize::from(index < bytes % count);
            let mut text = marker.clone();
            text.push_str(&random_ascii(size - marker.len(), &mut runner)?);
            digest.update(text.as_bytes());
            messages.push(Message::text("user", text));
        }
        Ok(Some(Self {
            session: Session {
                id: 0,
                recovery: Default::default(),
                messages,
                summaries: vec![],
                context_tokens: 0,
                context_revision: 0,
            },
            bytes,
            sha256: format!("sha256:{:x}", digest.finalize()),
            marker,
        }))
    }

    pub(super) fn seed(
        &mut self,
        snapshot: &mut Snapshot,
        journal: &mut Journal,
    ) -> ProbeResult<()> {
        let id = snapshot
            .next_id
            .checked_add(1)
            .ok_or("archive.seed: ID exhausted")?;
        if snapshot.sessions.contains_key(&id) {
            return Err("archive.seed: high water ID collision".into());
        }
        self.session.id = id;
        snapshot.next_id = id;
        snapshot.sessions.insert(id, self.session.clone());
        journal
            .append(snapshot)
            .map_err(|e| format!("archive.seed.append: {e}"))
    }

    pub(super) fn verify(
        &self,
        snapshot: &Snapshot,
        stage: &str,
    ) -> ProbeResult<usize> {
        let id = self.session.id;
        let session = snapshot
            .sessions
            .get(&id)
            .ok_or_else(|| format!("archive.{stage}: session missing"))?;
        let recovery = |s: &Session| {
            serde_json::to_value(&s.recovery)
                .map_err(|e| format!("archive.{stage}.recovery: {e}"))
        };
        if session.id != id
            || session.messages != self.session.messages
            || !session.summaries.is_empty()
            || session.context_tokens != 0
            || session.context_revision != 0
            || recovery(session)? != recovery(&self.session)?
            || snapshot.next_id < id
            || snapshot.agents.values().any(|a| a.session == id)
            || snapshot.subagents.values().any(|d| d.agent.session == id)
        {
            return Err(format!("archive.{stage}: seed state changed"));
        }
        Ok(session.messages.iter().map(|m| m.content.len()).sum())
    }

    pub(super) fn metadata(&self) -> Value {
        json!({
            "bytes": self.bytes, "sha256": self.sha256,
            "session_id": self.session.id,
            "messages": self.session.messages.len(),
            "message_limit_bytes": MESSAGE_LIMIT,
            "wire_policy": "random_marker_absent_in_every_request"
        })
    }

    pub(super) fn watch_requests(&self) -> Watch {
        MARKER.with(|slot| *slot.borrow_mut() = Some(self.marker.clone()));
        Watch
    }
}

pub(super) struct Watch;
impl Drop for Watch {
    fn drop(&mut self) {
        MARKER.with(|slot| *slot.borrow_mut() = None);
    }
}

fn contains_marker(value: &Value, marker: &str) -> bool {
    match value {
        Value::String(text) if marker.len() < 32 => text == marker,
        Value::String(text) => text.contains(marker),
        Value::Array(items) => items.iter().any(|v| contains_marker(v, marker)),
        Value::Object(fields) => {
            fields.values().any(|v| contains_marker(v, marker))
        }
        _ => false,
    }
}

pub(super) fn verify_request(payload: &Value) -> ProbeResult<()> {
    MARKER.with(|slot| {
        if slot
            .borrow()
            .as_deref()
            .is_some_and(|marker| contains_marker(payload, marker))
        {
            return Err(
                "archive.wire: archived marker in active request".into()
            );
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    proptest! {
        #[test]
        fn decimal_sizes(bytes in 0usize..=LIMIT) {
            prop_assert_eq!(parse(&bytes.to_string()).unwrap(), bytes);
        }

        #[test]
        fn reject_invalid_decimal(raw in ".{0,80}") {
            let valid = !raw.is_empty()
                && raw.bytes().all(|b| b.is_ascii_digit())
                && raw.parse::<usize>().is_ok_and(|n| n <= LIMIT);
            prop_assert_eq!(parse(&raw).is_ok(), valid);
        }

        #[test]
        fn seed_roundtrip(
            bytes in prop_oneof![
                1usize..=2048, Just(65_535usize),
                Just(65_536usize), Just(65_537usize),
            ],
            high_water in 1u64..1_000_000,
        ) {
            let mut archive = Archive::prepare(bytes).unwrap().unwrap();
            prop_assert_eq!(archive.session.messages.iter()
                .map(|m| m.content.len()).sum::<usize>(), bytes);
            prop_assert!(archive.session.messages.iter().all(|m|
                m.content.is_ascii() && m.content.len() <= MESSAGE_LIMIT));
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("history.jsonl");
            let (mut journal, mut snapshot) = Journal::open(&path).unwrap();
            snapshot.next_id = high_water;
            archive.seed(&mut snapshot, &mut journal).unwrap();
            prop_assert_eq!(snapshot.next_id, high_water + 1);
            prop_assert_eq!(
                archive.verify(&snapshot, "seed").unwrap(), bytes
            );
            drop(journal);
            let (_journal, restored) = Journal::open(&path).unwrap();
            prop_assert_eq!(
                archive.verify(&restored, "reopen").unwrap(), bytes
            );
            let content: String = restored.sessions[&snapshot.next_id]
                .messages.iter().map(|m| m.content.as_str()).collect();
            let digest = format!(
                "sha256:{:x}", Sha256::digest(content.as_bytes())
            );
            prop_assert_eq!(&archive.sha256, &digest);
            let _watch = archive.watch_requests();
            let leaked = json!({"input": [
                {"text": archive.session.messages[0].content}
            ]});
            let clean = json!({"input": []});
            prop_assert!(verify_request(&leaked).is_err());
            prop_assert!(verify_request(&clean).is_ok());
            snapshot.sessions.get_mut(&snapshot.next_id).unwrap()
                .messages[0].content.push('!');
            prop_assert!(archive.verify(&snapshot, "changed").is_err());
        }
    }

    #[test]
    fn limits_and_disabled_seed() {
        assert_eq!(parse("33554432").unwrap(), LIMIT);
        assert!(parse("33554433").is_err());
        assert!(Archive::prepare(LIMIT + 1).is_err());
        assert!(Archive::prepare(0).unwrap().is_none());
        for raw in ["", " 1", "1 ", "+1", "-1", "1.0", "１"] {
            assert!(parse(raw).is_err(), "{raw:?}");
        }
        let mut archive = Archive::prepare(1).unwrap().unwrap();
        let root = tempfile::tempdir().unwrap();
        let (mut journal, mut snapshot) =
            Journal::open(&root.path().join("history.jsonl")).unwrap();
        snapshot.next_id = u64::MAX;
        assert!(archive.seed(&mut snapshot, &mut journal).is_err());
        assert!(snapshot.sessions.is_empty());
    }
}
