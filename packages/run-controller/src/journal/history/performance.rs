//! Explicit private probe for 8KiB pages within a large archived message.
//! The production Journal uses 64KiB chunks; this isolated store uses 4KiB.
use super::*;
use crate::{Message, Session, Snapshot};

// Share only the test report writer within this crate, keeping private storage
// access local to this ignored module.
#[allow(dead_code)]
#[path = "../../../tests/performance_storage/report.rs"]
mod report;
mod fixture {
    pub const SEED: u64 = 20261212;
}
use report::{Result, Samples, timed};

const PAGE: usize = 8192;
const BODY: usize = 1024 * 1024;

#[test]
#[ignore = "explicit private 8KiB body-position performance collection"]
fn performance_storage_body_pages() -> Result<()> {
    let config = report::Config::read()?;
    let mut samples = Samples::new(&config);
    let result = report::catch(|| {
        for &scale in config.scales() {
            eprintln!("storage private body probe: {scale} messages");
            probe(scale, &mut samples)?;
        }
        samples.check()
    });
    report::write_probe(&config, &samples, &result)?;
    result
}

fn seed(store: &mut HistoryStore, scale: usize) -> Result<(FrozenView, u64)> {
    let estimate = scale
        .checked_mul(2048)
        .and_then(|v| v.checked_add(BODY))
        .ok_or("generator budget overflow")?;
    assert!(estimate <= report::BUDGET);
    let mut messages = Vec::with_capacity(scale);
    for index in 0..scale {
        let text = if index == 0 {
            "a".repeat(PAGE) + &"m".repeat(BODY - 2 * PAGE) + &"z".repeat(PAGE)
        } else {
            format!("seed={};message={index:06}", fixture::SEED)
        };
        messages.push(Message::text("user", text));
    }
    let mut session = Session {
        recovery: Default::default(),
        id: 2,
        messages,
        summaries: vec![],
        context_tokens: 0,
        context_revision: 1,
    };
    session.recovery.project.id = "private-storage-baseline".into();
    magumu_context::synchronize(&mut session)
        .map_err(|error| format!("history synchronization: {error:?}"))?;
    let message = session.recovery.sources[0].reference.message;
    let scope = HistoryScope {
        project: session.recovery.project.id.clone(),
        session: 2,
    };
    let mut snapshot = Snapshot::default();
    snapshot.sessions.insert(2, session);
    let transaction = store.connection.transaction().map_err(sql_error)?;
    super::snapshot::synchronize(&transaction, &snapshot, 4096, 16384)?;
    transaction.commit().map_err(sql_error)?;
    Ok((store.latest(&scope)?, message))
}

fn body_budget() -> PageBudget {
    PageBudget {
        items: 2,
        bytes: PAGE,
    }
}

fn tail_cursor(
    store: &HistoryStore,
    view: &FrozenView,
    message: u64,
) -> Result<BodyCursor> {
    let mut cursor = None;
    let mut bytes = 0;
    loop {
        let page = store.read(
            view,
            message,
            BodyField::Content,
            cursor.as_ref(),
            body_budget(),
        )?;
        assert_eq!(page.bytes.len(), PAGE);
        let expected = if bytes == 0 {
            b'a'
        } else if bytes + PAGE == BODY {
            b'z'
        } else {
            b'm'
        };
        assert!(page.bytes.iter().all(|byte| *byte == expected));
        bytes += page.bytes.len();
        if page.next.is_none() {
            assert_eq!(bytes, BODY);
            return cursor.ok_or_else(|| "tail cursor missing".into());
        }
        cursor = page.next;
    }
}

fn verify_count(
    store: &HistoryStore,
    view: &FrozenView,
    scale: usize,
) -> Result<()> {
    let mut cursor = None;
    let mut count = 0;
    loop {
        let page = store.directory(
            view,
            cursor.as_ref(),
            PageBudget {
                items: 16,
                bytes: PAGE,
            },
        )?;
        assert!(!page.items.is_empty());
        assert!(page.bytes <= PAGE);
        for item in page.items {
            assert_eq!(item.ordinal, count as u64);
            count += 1;
        }
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(count, scale);
    Ok(())
}

fn probe(scale: usize, samples: &mut Samples) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("private.sqlite");
    let mut store = HistoryStore::open(&path, 4096, 16384, 4096)?;
    let (view, message) = seed(&mut store, scale)?;
    verify_count(&store, &view, scale)?;
    let tail = tail_cursor(&store, &view, message)?;
    let rounds = samples.requested();
    for round in 0..rounds {
        if round % 10 == 0 {
            eprintln!("private body {scale}: sample {round}/{rounds}");
        }
        for (id, cursor, expected) in [
            ("private_body_head", None, b'a'),
            ("private_body_tail", Some(&tail), b'z'),
        ] {
            let (ns, result) = timed(|| {
                store.read(
                    &view,
                    message,
                    BodyField::Content,
                    cursor,
                    body_budget(),
                )
            });
            let page = result?;
            assert_eq!(page.bytes.len(), PAGE);
            assert!(page.bytes.iter().all(|byte| *byte == expected));
            assert_eq!(page.next.is_none(), cursor.is_some());
            samples.time(
                scale,
                id,
                "private HistoryStore fixed 8KiB page; 4KiB chunks",
                ns,
            );
            samples.bytes(scale, &format!("{id}_bytes"), page.bytes.len());
            samples.count(scale, &format!("{id}_pages"), 1);
        }
        assert_eq!(store.latest(&view.scope)?, view);
        assert_eq!(store.version(&view, message)?, 1);
        drop(store);
        let (ns, reopened) =
            timed(|| HistoryStore::open(&path, 4096, 16384, 4096));
        store = reopened?;
        assert_eq!(store.latest(&view.scope)?, view);
        let read = store.read(
            &view,
            message,
            BodyField::Content,
            Some(&tail),
            body_budget(),
        )?;
        assert_eq!(read.bytes, vec![b'z'; PAGE]);
        samples.time(
            scale,
            "private_history_reopen",
            "open private HistoryStore connection/schema; 4KiB chunks",
            ns,
        );
        samples.count(scale, "private_reopen_verified_messages", scale);
    }
    drop(store);
    directory.close()?;
    Ok(())
}
