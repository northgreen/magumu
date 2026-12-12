//! Bounded deterministic input generation and exact content verification.
use super::report::{BUDGET, Result};
use magumu_run_controller::{
    Agent, Mail, MailDelivery, Message, Session, Snapshot,
};
use std::{io::Write, path::Path};

pub const SEED: u64 = 20261212;
pub const PROJECT: &str = "storage-baseline-20261212";
pub const PAGE: usize = 8192;
pub const LONG: usize = PAGE;

pub fn text(index: usize) -> String {
    if index == 0 {
        return "a".repeat(PAGE);
    }
    format!("seed={SEED};message={index:06}")
}

pub fn snapshot(directory: &Path, scale: usize) -> Result<Snapshot> {
    // Bound generator allocations before reserving; the measured data includes
    // Message, source metadata, Mail and owned strings, not 8KiB per message.
    let bound = scale
        .checked_mul(2048)
        .and_then(|v| v.checked_add(2 * LONG))
        .ok_or("generator budget overflow")?;
    if bound > BUDGET {
        return Err("generator exceeds 256MiB budget".into());
    }
    let mut messages = Vec::with_capacity(scale);
    let mut mail = Vec::with_capacity(scale);
    for index in 0..scale {
        let content = if index + 1 == scale {
            "z".repeat(PAGE)
        } else {
            text(index)
        };
        messages.push(Message::text("user", content));
        mail.push(Mail {
            delivery: MailDelivery::Historical,
            id: index as u64 + 10,
            from: 1,
            to: 1,
            task: None,
            reply_to: None,
            text: format!("seed={SEED};entity={index:06}"),
        });
    }
    let mut session = Session {
        recovery: Default::default(),
        id: 2,
        messages,
        summaries: vec![],
        context_tokens: 0,
        context_revision: 1,
    };
    session.recovery.project.id = PROJECT.into();
    magumu_context::synchronize(&mut session)
        .map_err(|error| format!("history synchronization: {error:?}"))?;
    let mut snapshot = Snapshot {
        sequence: 1,
        next_id: scale as u64 + 100,
        mail,
        ..Snapshot::default()
    };
    snapshot.sessions.insert(2, session);
    snapshot.agents.insert(
        1,
        Agent {
            backend: None,
            id: 1,
            name: "storage-baseline".into(),
            role: magumu_run_controller::AgentSettings::demo().roles[0]
                .name
                .clone(),
            model: "demo".into(),
            workspace: directory.into(),
            session: 2,
            current: None,
            queue: vec![],
            revision: 1,
            enabled: false,
        },
    );
    assert!(json_bytes(&snapshot)? <= bound);
    check(&snapshot, scale)?;
    Ok(snapshot)
}

pub fn check(snapshot: &Snapshot, scale: usize) -> Result<()> {
    assert_eq!(snapshot.agents.len(), 1);
    assert_eq!(snapshot.sessions.len(), 1);
    assert_eq!(snapshot.mail.len(), scale);
    let session = &snapshot.sessions[&2];
    assert_eq!(session.messages.len(), scale);
    assert_eq!(session.recovery.sources.len(), scale);
    for (index, message) in session.messages.iter().enumerate() {
        assert_eq!(message.role, "user");
        if index + 1 == scale {
            assert_eq!(message.content, "z".repeat(PAGE));
        } else {
            assert_eq!(message.content, text(index));
        }
        assert_eq!(session.recovery.sources[index].ordinal, index);
    }
    for (index, mail) in snapshot.mail.iter().enumerate() {
        assert_eq!(mail.id, index as u64 + 10);
        assert_eq!(mail.delivery, MailDelivery::Historical);
        if index != 0 {
            assert_eq!(mail.text, format!("seed={SEED};entity={index:06}"));
        }
    }
    Ok(())
}

/// Count actual serialized bytes through a writer without allocating a DTO copy.
pub fn json_bytes(value: &impl serde::Serialize) -> Result<usize> {
    struct Counter(usize);
    impl Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_add(bytes.len())
                .ok_or_else(|| std::io::Error::other("byte count overflow"))?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    serde_json::to_writer(&mut counter, value)?;
    Ok(counter.0)
}

/// Verify complete projections without materializing another encoded tree.
pub fn json_digest(value: &impl serde::Serialize) -> Result<[u8; 32]> {
    use sha2::{Digest, Sha256};
    struct HashWriter(Sha256);
    impl Write for HashWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.update(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut writer = HashWriter(Sha256::new());
    serde_json::to_writer(&mut writer, value)?;
    Ok(writer.0.finalize().into())
}
