//! Sampling primitives and the business-samples-v1 JSON envelope.

use super::{Result, failure, require};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet, future::Future, io::Write, path::Path, time::Instant,
};

pub(super) const WARMUP: usize = 4;

/// Parsed measurement identity; workload size stays fixed across all series.
pub(super) struct Config {
    pub samples: usize,
    profile: String,
    binary_sha256: Option<String>,
}

impl Config {
    /// Reject malformed settings before constructing any managed resources.
    pub fn read() -> Result<Self> {
        let samples = optional("MAGUMU_BASELINE_SAMPLES")?
            .unwrap_or_else(|| "100".into())
            .parse::<usize>()
            .map_err(failure)?;
        require(samples >= 100, "MAGUMU_BASELINE_SAMPLES must be >= 100")?;
        require(samples <= 1000, "MAGUMU_BASELINE_SAMPLES must be <= 1000")?;
        let profile = optional("MAGUMU_BASELINE_PROFILE")?
            .unwrap_or_else(|| "dev".into());
        require(!profile.is_empty(), "build profile must be nonempty")?;
        let binary_sha256 = optional("MAGUMU_BASELINE_BINARY_SHA256")?;
        if let Some(hash) = &binary_sha256 {
            require(
                hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
                "MAGUMU_BASELINE_BINARY_SHA256 must be 64 hexadecimal digits",
            )?;
        }
        Ok(Self {
            samples,
            profile,
            binary_sha256,
        })
    }
}

/// Distinguish an absent setting from invalid Unicode configuration.
fn optional(name: &str) -> Result<Option<String>> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(error) => Err(failure(format!("{name}: {error}"))),
    }
}

/// Raw observations in execution order, with the exact operation described.
pub(super) struct Series {
    pub id: &'static str,
    unit: &'static str,
    operation: &'static str,
    values: Vec<u64>,
}

impl Series {
    /// Allocate the collector before entering a measured operation.
    pub fn new(
        id: &'static str,
        unit: &'static str,
        operation: &'static str,
        samples: usize,
    ) -> Self {
        Self {
            id,
            unit,
            operation,
            values: Vec::with_capacity(samples),
        }
    }

    /// Discard four complete warmup rounds while retaining raw sample order.
    pub fn record(&mut self, round: usize, nanoseconds: u64) {
        if round >= WARMUP {
            self.values.push(nanoseconds);
        }
    }

    /// Emit nearest-rank statistics linked to their original raw series.
    fn metrics(&self) -> Vec<Value> {
        let mut sorted = self.values.clone();
        sorted.sort_unstable();
        [("p50", 50), ("p95", 95), ("max", 100)]
            .into_iter()
            .map(|(statistic, percent)| {
                let rank = sorted.len() / 100 * percent
                    + (sorted.len() % 100 * percent).div_ceil(100);
                json!({
                    "id": format!("{}.{statistic}", self.id),
                    "unit": "ns", "statistic": statistic,
                    "value": sorted[rank - 1], "resolution_ns": 1000,
                    "reference_unit": self.unit, "sample_key": self.id,
                    "sample_count": self.values.len(),
                    "operation": self.operation,
                })
            })
            .collect()
    }
}

/// Completed series and the serialized size of the real public snapshot.
pub(super) struct Collection {
    pub series: Vec<Series>,
    pub snapshot_bytes: usize,
}

impl Collection {
    /// Require every declared path to contribute the full sample population.
    pub fn check(&self, samples: usize) -> Result<()> {
        require(self.series.len() == 11, "expected 11 hotpath series")?;
        let mut ids = BTreeSet::new();
        for series in &self.series {
            require(ids.insert(series.id), "duplicate sample key")?;
            require(
                series.values.len() == samples,
                &format!("{} has an incomplete sample population", series.id),
            )?;
            require(
                series.values.iter().all(|value| *value > 0),
                &format!("{} has a zero-duration observation", series.id),
            )?;
        }
        Ok(())
    }
}

/// Measure only execution and result construction, retaining wall-time waits.
pub(super) fn timed<T>(operation: impl FnOnce() -> T) -> (u64, T) {
    let delay = injected_delay();
    let start = Instant::now();
    if !delay.is_zero() {
        std::thread::sleep(delay);
    }
    let result = operation();
    (elapsed(start), result)
}

/// Start the clock after the caller has constructed the input and future.
pub(super) async fn timed_async<T>(
    operation: impl Future<Output = T>,
) -> (u64, T) {
    let delay = injected_delay();
    let start = Instant::now();
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    let result = operation.await;
    (elapsed(start), result)
}

/// Explicit fault experiment for checking wall-time regression detection.
fn injected_delay() -> std::time::Duration {
    static DELAY: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let nanos = DELAY.get_or_init(|| {
        std::env::var("MAGUMU_BASELINE_INJECT_WAIT_NS")
            .map(|value| value.parse::<u64>().expect("valid injected wait"))
            .unwrap_or(0)
    });
    assert!(
        *nanos <= 1_000_000_000,
        "injected wait is bounded to one second"
    );
    std::time::Duration::from_nanos(*nanos)
}

/// Keep Instant's raw nanoseconds; reported resolution is a comparison floor.
fn elapsed(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_nanos()).expect("duration fits u64 ns")
}

/// Assemble a result only after correctness checks and resource joins finish.
pub(super) fn document(
    config: Option<&Config>,
    result: &Result<Collection>,
) -> Value {
    let mut output = json!({
        "schema_version": 1,
        "status": if result.is_ok() { "pass" } else { "error" },
        "error": result.as_ref().err().map(ToString::to_string),
        "experiment": {
            "injected_wait_ns": injected_delay().as_nanos() as u64,
        },
        "identity": identity(config),
        "binary_sha256": config.and_then(|c| c.binary_sha256.as_deref()),
        "snapshot_json_bytes": result.as_ref().ok().map(|c| c.snapshot_bytes),
        "timing": { "clock": "monotonic", "resolution_ns": 1000,
                    "observation_interval_ns": 0 },
        "metrics": [], "raw_samples_ns": {},
        "correctness": { "passed": result.is_ok() },
    });
    if let Ok(collection) = result {
        output["metrics"] = json!(
            collection
                .series
                .iter()
                .flat_map(Series::metrics)
                .collect::<Vec<_>>()
        );
        for series in &collection.series {
            output["raw_samples_ns"][series.id] = json!(series.values);
        }
        output["correctness"] = json!({
            "passed": true, "terminal_backend": "TestBackend",
            "ui_closed": true, "application_shutdown_joined": true,
            "journal_recovery_checked": true, "temporary_state_removed": true,
        });
    }
    output
}

/// Record fixed generation and reset rules separately from candidate identity.
fn identity(config: Option<&Config>) -> Value {
    json!({
        "scenario_revision": "managed-hotpaths-v2-sqlite",
        "measurement_protocol": "business-samples-v2",
        "build_profile": config.map(|c| c.profile.as_str()),
        "workload": {
            "samples": config.map(|c| c.samples), "warmup_rounds": WARMUP,
            "seed": 0, "agents": 1, "messages": 80,
            "lines_per_message": 20, "tools": 0,
            "history_template": "history line {index:03} wrapped words 中文\n",
            "width": super::ui::WIDTH, "height": super::ui::HEIGHT,
            "operations_per_sample": 1,
            "draft_prefix": super::ui::PREFIX, "input_character": "x",
            "input_reset": "Backspace + Prepare + TestBackend draw",
            "journal_seed_records": 1,
            "journal_reset": concat!(
                "independent SQLite per round; ",
                "initialized outside timer",
            ),
            "journal_storage": "temporary filesystem; warm page cache",
            "journal_append": concat!(
                "entity comparison + changed-entity transaction ",
                "+ FULL sync",
            ),
            "journal_open": "steady SQLite reopen + recovery + commit",
        },
    })
}

/// Persist a complete JSON file through an atomic same-directory replacement.
pub(super) fn write_atomic(path: &Path, document: &Value) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(failure)?;
    let mut temporary =
        tempfile::NamedTempFile::new_in(parent).map_err(failure)?;
    let bytes = serde_json::to_vec_pretty(document).map_err(failure)?;
    temporary.write_all(&bytes).map_err(failure)?;
    temporary.as_file().sync_all().map_err(failure)?;
    temporary.persist(path).map_err(failure)?;
    Ok(())
}
