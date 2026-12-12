//! Fixed restored business state, public snapshot codecs and disk Journal.

use super::{Result, failure, report, require};
use composition_compat::ComponentValue;
use magumu_run_controller::Journal;
use magumu_session_api::{Agent, Client, Message, Session, Snapshot};
use report::{Collection, Series, WARMUP, timed, timed_async};
use std::{collections::BTreeMap, hint::black_box, io::Write, path::Path};

/// Restore the same offline history into the actor and its UI consumer.
pub(super) fn history(directory: &Path) -> Result<Snapshot> {
    let agent = Agent {
        backend: None,
        id: 1,
        name: "baseline".into(),
        role: "reviewer".into(),
        model: "demo".into(),
        workspace: directory.canonicalize().map_err(failure)?,
        session: 2,
        current: None,
        queue: vec![],
        revision: 1,
        enabled: true,
    };
    Ok(Snapshot {
        sequence: 1,
        next_id: 2,
        agents: BTreeMap::from([(1, agent)]),
        sessions: BTreeMap::from([(2, history_session())]),
        ..Snapshot::default()
    })
}

/// Keep all 80 messages deterministic, including their empty metadata fields.
fn history_session() -> Session {
    Session {
        recovery: Default::default(),
        id: 2,
        messages: (0..80)
            .map(|index| Message::text("assistant", history_message(index)))
            .collect(),
        summaries: vec![],
        context_tokens: 0,
        context_revision: 1,
    }
}

/// Generate twenty identical lines for each stable message index.
fn history_message(index: usize) -> String {
    format!("history line {index:03} wrapped words 中文\n").repeat(20)
}

/// Check the actual restored workload after every public snapshot operation.
pub(super) fn check_history(snapshot: &Snapshot) -> Result<()> {
    require(snapshot.agents.len() == 1, "expected one restored agent")?;
    let agent = snapshot
        .agents
        .get(&1)
        .ok_or_else(|| failure("restored agent 1 is missing"))?;
    require(
        agent.id == 1
            && agent.name == "baseline"
            && agent.session == 2
            && agent.model == "demo"
            && agent.role == "reviewer"
            && agent.current.is_none()
            && agent.queue.is_empty(),
        "restored agent identity or execution state changed",
    )?;
    require(
        snapshot.sessions.len() == 1,
        "expected one restored session",
    )?;
    let session = snapshot
        .sessions
        .get(&2)
        .ok_or_else(|| failure("restored session 2 is missing"))?;
    require(session.messages.len() == 80, "expected 80 history messages")?;
    for (index, message) in session.messages.iter().enumerate() {
        require(
            message.role == "assistant"
                && message.content == history_message(index),
            "history content differs from the fixed 80 x 20 workload",
        )?;
    }
    require(
        snapshot.tasks.is_empty()
            && snapshot.runs.is_empty()
            && snapshot.tools.is_empty(),
        "offline fixture unexpectedly executed business work",
    )
}

/// Collect actor requests first, then frozen DTO and persistence operations.
pub(super) async fn sample(
    client: &Client,
    snapshot: &Snapshot,
    directory: &Path,
    samples: usize,
) -> Result<Collection> {
    let encoded = serde_json::to_vec(snapshot).map_err(failure)?;
    let mut series = vec![sample_fetch(client, snapshot, samples).await?];
    series.extend(sample_codecs(snapshot, &encoded, samples)?);
    series.extend(sample_journal(snapshot, directory, samples)?);
    Ok(Collection {
        series,
        snapshot_bytes: encoded.len(),
    })
}

/// Include the managed request, actor snapshot and public client decoding.
async fn sample_fetch(
    client: &Client,
    reference: &Snapshot,
    samples: usize,
) -> Result<Series> {
    let mut series = Series::new(
        "snapshot_fetch",
        "Us",
        "public client.snapshot: managed request, actor clone, wire roundtrip",
        samples,
    );
    for round in 0..samples + WARMUP {
        let (ns, snapshot) = timed_async(client.snapshot()).await;
        let snapshot = snapshot.map_err(failure)?;
        check_history(&snapshot)?;
        require(
            snapshot.sequence == reference.sequence,
            "idle actor sequence changed while sampling snapshots",
        )?;
        series.record(round, ns);
    }
    Ok(series)
}

/// Preallocate collectors and fixtures before measuring each owned conversion.
fn sample_codecs(
    snapshot: &Snapshot,
    encoded: &[u8],
    samples: usize,
) -> Result<Vec<Series>> {
    let definitions = [
        (
            "snapshot_clone",
            "Um",
            "Snapshot.clone on frozen public facts",
        ),
        (
            "snapshot_into_value",
            "Us",
            "ComponentValue::into_value; owned DTO",
        ),
        (
            "snapshot_from_value",
            "Us",
            "ComponentValue::from_value; owned tree",
        ),
        (
            "snapshot_json_encode",
            "Us",
            "serde_json::to_vec on public Snapshot",
        ),
        (
            "snapshot_json_decode",
            "Us",
            "serde_json::from_slice into Snapshot",
        ),
    ];
    let mut series: Vec<_> = definitions
        .into_iter()
        .map(|(id, unit, op)| Series::new(id, unit, op, samples))
        .collect();
    let wire = snapshot.clone().into_value()?;
    for round in 0..samples + WARMUP {
        let (ns, copy) = timed(|| black_box(snapshot).clone());
        check_encoded(&copy, encoded)?;
        series[0].record(round, ns);
        sample_values(snapshot, &wire, encoded, round, &mut series)?;
        sample_json(snapshot, encoded, round, &mut series)?;
    }
    Ok(series)
}

/// Clone consumed inputs before starting either ComponentValue clock.
fn sample_values(
    snapshot: &Snapshot,
    wire: &composition_compat::Value,
    encoded: &[u8],
    round: usize,
    series: &mut [Series],
) -> Result<()> {
    let input = snapshot.clone();
    let (ns, value) = timed(|| black_box(input).into_value());
    let restored = Snapshot::from_value(value?)?;
    check_encoded(&restored, encoded)?;
    series[1].record(round, ns);
    let input = wire.clone();
    let (ns, restored) = timed(|| Snapshot::from_value(black_box(input)));
    check_encoded(&restored?, encoded)?;
    series[2].record(round, ns);
    Ok(())
}

/// Keep JSON validation and result destruction outside the timed codecs.
fn sample_json(
    snapshot: &Snapshot,
    encoded: &[u8],
    round: usize,
    series: &mut [Series],
) -> Result<()> {
    let (ns, bytes) = timed(|| serde_json::to_vec(black_box(snapshot)));
    require(bytes.map_err(failure)? == encoded, "JSON encoding changed")?;
    series[3].record(round, ns);
    let (ns, decoded) =
        timed(|| serde_json::from_slice::<Snapshot>(black_box(encoded)));
    check_encoded(&decoded.map_err(failure)?, encoded)?;
    series[4].record(round, ns);
    Ok(())
}

/// Compare the entire persistent JSON projection, plus exact history content.
fn check_encoded(snapshot: &Snapshot, expected: &[u8]) -> Result<()> {
    check_history(snapshot)?;
    require(
        serde_json::to_vec(snapshot).map_err(failure)? == expected,
        "snapshot roundtrip changed its JSON projection",
    )
}

/// Each hot-cache open reads exactly one seeded record and appends recovery.
fn sample_journal(
    snapshot: &Snapshot,
    directory: &Path,
    samples: usize,
) -> Result<Vec<Series>> {
    let mut persistent = snapshot.clone();
    persistent.components.clear();
    let mut seed = serde_json::to_vec(&persistent).map_err(failure)?;
    seed.push(b'\n');
    let mut next = persistent.clone();
    next.sequence = next
        .sequence
        .checked_add(1)
        .ok_or_else(|| failure("journal sequence overflow"))?;
    let expected = serde_json::to_vec(&next).map_err(failure)?;
    let path = directory.join("baseline.jsonl");
    let mut open = Series::new(
        "journal_open",
        "Us",
        "Journal::open: lock, decode one record, recover, encode/write/sync",
        samples,
    );
    let mut append = Series::new(
        "journal_append",
        "Us",
        "Journal::append: persistent clone, JSON encode, write, flush, sync_data",
        samples,
    );
    for round in 0..samples + WARMUP {
        reset_journal(&path, &seed)?;
        let (ns, opened) = timed(|| Journal::open(black_box(&path)));
        let (mut journal, restored) = opened.map_err(failure)?;
        check_encoded(&restored, &seed[..seed.len() - 1])?;
        open.record(round, ns);
        let (ns, written) = timed(|| journal.append(black_box(&next)));
        written.map_err(failure)?;
        append.record(round, ns);
        drop(journal);
        check_journal(&path, &expected)?;
    }
    Ok(vec![open, append])
}

/// Restore and synchronize the seed before timing; file growth stays fixed.
fn reset_journal(path: &Path, seed: &[u8]) -> Result<()> {
    let mut file = std::fs::File::create(path).map_err(failure)?;
    file.write_all(seed).map_err(failure)?;
    file.sync_all().map_err(failure)
}

/// Check the complete durable record and reacquire its released Journal lock.
fn check_journal(path: &Path, expected: &[u8]) -> Result<()> {
    let bytes = std::fs::read_to_string(path).map_err(failure)?;
    require(bytes.ends_with('\n'), "Journal record is incomplete")?;
    require(bytes.lines().count() == 3, "Journal record count changed")?;
    let last = bytes
        .lines()
        .last()
        .ok_or_else(|| failure("Journal checkpoint is missing"))?;
    let written: Snapshot = serde_json::from_str(last).map_err(failure)?;
    check_encoded(&written, expected)?;
    let (journal, restored) = Journal::open(path).map_err(failure)?;
    check_encoded(&restored, expected)?;
    drop(journal);
    Ok(())
}
