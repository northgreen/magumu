use magumu_run_controller::{Error, Journal, Result};
use magumu_session_api::SourceRef;
use std::path::Path;

const USAGE: &str = "magumu repair-archive JOURNAL.jsonl ORDINAL SOURCE.json";

pub(super) fn command(mut args: impl Iterator<Item = String>) -> Result<()> {
    let path = args.next();
    let ordinal = args.next();
    if path.as_deref() == Some("--help") && ordinal.is_none() {
        println!("{USAGE}");
        return Ok(());
    }
    let (Some(path), Some(ordinal), Some(input), None) =
        (path, ordinal, args.next(), args.next())
    else {
        return Err(Error::Configuration(USAGE.into()));
    };
    let ordinal: usize = ordinal.parse().map_err(|_| {
        Error::Configuration(
            "repair-archive requires an unsigned ordinal".into(),
        )
    })?;
    let source: SourceRef = serde_json::from_reader(std::io::BufReader::new(
        std::fs::File::open(input)?,
    ))
    .map_err(|error| {
        Error::Configuration(format!("invalid SourceRef: {error}"))
    })?;
    let receipt =
        Journal::repair_archive_gap(Path::new(&path), ordinal, &source)?;
    let json = serde_json::to_string(&receipt)
        .map_err(|error| Error::Protocol(error.to_string()))?;
    println!("{json}");
    Ok(())
}
