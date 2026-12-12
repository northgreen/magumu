//! First migration, empty initialization and steady SQLite operations.
use super::{
    fixture,
    report::{Result, Samples, timed},
    reset,
};
use magumu_run_controller::{Journal, Snapshot};
use std::{fs, io::Write, path::Path};

pub fn sample(
    snapshot: &Snapshot,
    directory: &Path,
    scale: usize,
    samples: &mut Samples,
) -> Result<()> {
    let seed_directory = tempfile::tempdir_in(directory)?;
    let seed_path = seed_directory.path().join("migration.jsonl");
    let generation =
        cold_samples(snapshot, directory, &seed_path, scale, samples)?;
    let mut next = snapshot.clone();
    next.sequence = 2;
    next.mail[0].text = "single-entity-update".into();
    let expected = fixture::json_digest(&next)?;
    let rounds = samples.requested();
    for round in 0..rounds {
        if round % 10 == 0 {
            eprintln!("storage {scale}: steady sample {round}/{rounds}");
        }
        let temporary = tempfile::tempdir_in(directory)?;
        let path = temporary.path().join("steady.jsonl");
        fs::copy(
            seed_path.with_extension("sqlite"),
            path.with_extension("sqlite"),
        )?;
        fs::copy(
            seed_path.with_extension("lock"),
            path.with_extension("lock"),
        )?;
        steady(&path, &next, expected, generation, scale, samples)?;
        temporary.close()?;
    }
    seed_directory.close()?;
    Ok(())
}

fn cold_samples(
    snapshot: &Snapshot,
    directory: &Path,
    seed_path: &Path,
    scale: usize,
    samples: &mut Samples,
) -> Result<u64> {
    let legacy = directory.join("legacy-seed.jsonl");
    let logical_bytes = fixture::json_bytes(snapshot)? as u64;
    let expected = fixture::json_digest(snapshot)?;
    seed(&legacy, snapshot)?;
    assert_eq!(fs::metadata(&legacy)?.len(), logical_bytes + 1);

    let mut generation = None;
    let rounds = samples.requested();
    for round in 0..rounds {
        if round % 10 == 0 {
            eprintln!("storage {scale}: cold sample {round}/{rounds}");
        }
        // A frozen seed supplies each round's start; only the first migrates.
        if round > 0 {
            let temporary = tempfile::tempdir_in(directory)?;
            let path = temporary.path().join("repeat.jsonl");
            fs::copy(
                seed_path.with_extension("sqlite"),
                path.with_extension("sqlite"),
            )?;
            fs::copy(
                seed_path.with_extension("lock"),
                path.with_extension("lock"),
            )?;
            let expected_generation = generation.ok_or("no seed generation")?;
            assert_eq!(
                migrate(&legacy, &path, snapshot, expected, scale, samples)?,
                expected_generation,
            );
            temporary.close()?;
            continue;
        }
        initialize(directory, scale, samples)?;
        generation = Some(migrate(
            &legacy, seed_path, snapshot, expected, scale, samples,
        )?);
        reset::seal(seed_path)?;
    }
    samples.record(
        scale,
        "fixture_json_bytes",
        "bytes",
        "serialized fixture logical bytes; streaming count",
        logical_bytes,
    );
    samples.count(scale, "fixture_messages", scale);
    samples.count(scale, "fixture_mail_entities", scale);
    generation.ok_or_else(|| "no migrated SQLite seed collected".into())
}

fn migrate(
    legacy: &Path,
    path: &Path,
    snapshot: &Snapshot,
    expected: [u8; 32],
    scale: usize,
    samples: &mut Samples,
) -> Result<u64> {
    let legacy_bytes = fs::copy(legacy, path)?;
    assert_eq!(legacy_bytes, fs::metadata(legacy)?.len());
    let (ns, opened) = timed(|| Journal::open(path));
    let (journal, restored) = opened?;
    fixture::check(&restored, scale)?;
    assert_eq!(restored.sequence, snapshot.sequence);
    assert_eq!(restored.mail[0].text, snapshot.mail[0].text);
    assert_eq!(fixture::json_digest(&restored)?, expected);
    samples.time(
        scale,
        "migration",
        "first JSONL import, validate, publish SQLite, restore",
        ns,
    );
    drop(restored);
    drop(journal);
    assert!(path.with_extension("sqlite").is_file());
    assert_eq!(fs::metadata(path)?.len(), legacy_bytes);
    let generation = Journal::durable_generation(path)?;
    samples.count(scale, "disk_start_generation", generation.try_into()?);
    Ok(generation)
}

fn seed(path: &Path, snapshot: &Snapshot) -> Result<()> {
    let mut writer = std::io::BufWriter::new(fs::File::create(path)?);
    serde_json::to_writer(&mut writer, snapshot)?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    writer.get_ref().sync_all()?;
    Ok(())
}

fn initialize(
    directory: &Path,
    scale: usize,
    samples: &mut Samples,
) -> Result<()> {
    let temporary = tempfile::tempdir_in(directory)?;
    let path = temporary.path().join("empty.jsonl");
    let (ns, result) = timed(|| Journal::open(&path));
    let (journal, restored) = result?;
    assert!(restored.sessions.is_empty());
    assert!(restored.agents.is_empty());
    samples.time(
        scale,
        "init",
        "new empty SQLite schema, publish, restore",
        ns,
    );
    drop(journal);
    assert!(Journal::read_latest(&path)?.sessions.is_empty());
    temporary.close()?;
    Ok(())
}

fn steady(
    path: &Path,
    next: &Snapshot,
    expected: [u8; 32],
    start_generation: u64,
    scale: usize,
    samples: &mut Samples,
) -> Result<()> {
    assert_eq!(Journal::durable_generation(path)?, start_generation);
    let (ns, opened) = timed(|| Journal::open(path));
    let (mut journal, restored) = opened?;
    assert_eq!(Journal::durable_generation(path)?, start_generation);
    fixture::check(&restored, scale)?;
    assert_eq!(restored.sequence, 1);
    samples.time(
        scale,
        "steady_open",
        "lock, SQLite full restore, recovery, unchanged diff",
        ns,
    );
    drop(restored);
    let before = Journal::durable_generation(path)?;
    let (ns, committed) = timed(|| journal.append(next));
    committed?;
    assert_eq!(Journal::durable_generation(path)?, before + 1);
    samples.count(scale, "single_entity_generation_delta", 1);
    samples.time(
        scale,
        "single_entity_commit",
        "one Mail update; Snapshot projection/diff and FULL transaction",
        ns,
    );
    drop(journal);
    let (ns, result) = timed(|| Journal::read_latest(path));
    let read = result?;
    assert_eq!(Journal::durable_generation(path)?, before + 1);
    fixture::check(&read, scale)?;
    assert_eq!(read.sequence, next.sequence);
    assert_eq!(read.mail[0].text, next.mail[0].text);
    assert_eq!(fixture::json_digest(&read)?, expected);
    samples.time(
        scale,
        "read_latest",
        "read-only SQLite reopen and full Snapshot restore",
        ns,
    );
    samples.bytes(scale, "read_latest_json_bytes", fixture::json_bytes(&read)?);
    samples.count(
        scale,
        "read_latest_messages",
        read.sessions[&2].messages.len(),
    );
    let (reopened, restored) = Journal::open(path)?;
    assert_eq!(restored.mail[0].text, next.mail[0].text);
    assert_eq!(restored.sequence, next.sequence);
    drop(reopened);
    Ok(())
}
