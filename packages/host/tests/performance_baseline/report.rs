//! Versioned raw samples, measurement identity and atomic JSON publication.

use super::{Result, failure, require};
use serde_json::{Map, Value, json};
use std::{collections::BTreeSet, io::Write, path::Path};

pub(super) const WARMUP: usize = 4;

/// Parse the runner's settings once, before starting managed resources.
pub(super) struct Config {
    pub samples: usize,
    profile: String,
    binary_sha256: Option<String>,
}

impl Config {
    pub fn read() -> Result<Self> {
        let samples = optional("MAGUMU_BASELINE_SAMPLES")?
            .unwrap_or_else(|| "100".into())
            .parse::<usize>()
            .map_err(failure)?;
        require(
            (100..=1000).contains(&samples),
            "MAGUMU_BASELINE_SAMPLES must be between 100 and 1000",
        )?;
        let profile = optional("MAGUMU_BASELINE_PROFILE")?
            .unwrap_or_else(|| "dev".into());
        require(!profile.is_empty(), "build profile must be nonempty")?;
        let binary_sha256 = optional("MAGUMU_BASELINE_BINARY_SHA256")?;
        if let Some(hash) = &binary_sha256 {
            require(
                hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
                "MAGUMU_BASELINE_BINARY_SHA256 needs 64 hexadecimal digits",
            )?;
        }
        Ok(Self {
            samples,
            profile,
            binary_sha256,
        })
    }
}

fn optional(name: &str) -> Result<Option<String>> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(error) => Err(failure(format!("{name}: {error}"))),
    }
}

/// Resource observations never acquire a reference-time normalization.
#[derive(Clone, Copy)]
pub(super) enum Unit {
    Nanoseconds,
    Bytes,
    Count,
}

impl Unit {
    fn name(self) -> &'static str {
        match self {
            Self::Nanoseconds => "ns",
            Self::Bytes => "bytes",
            Self::Count => "count",
        }
    }

    fn is_time(self) -> bool {
        matches!(self, Self::Nanoseconds)
    }
}

/// Preallocated observations preserve execution order across all percentiles.
pub(super) struct Series {
    id: String,
    unit: Unit,
    operation: String,
    values: Vec<u64>,
}

impl Series {
    pub fn new(
        id: impl Into<String>,
        unit: Unit,
        operation: impl Into<String>,
        samples: usize,
    ) -> Self {
        Self {
            id: id.into(),
            unit,
            operation: operation.into(),
            values: Vec::with_capacity(samples),
        }
    }

    pub fn record(&mut self, round: usize, value: u64) {
        if round >= WARMUP {
            self.values.push(value);
        }
    }

    fn metrics(&self) -> Vec<Value> {
        let mut sorted = self.values.clone();
        sorted.sort_unstable();
        [("p50", 50), ("p95", 95), ("max", 100)]
            .into_iter()
            .map(|(statistic, percentile)| {
                let rank = (sorted.len() * percentile).div_ceil(100);
                let mut metric = json!({
                    "id": format!("{}.{statistic}", self.id),
                    "unit": self.unit.name(), "statistic": statistic,
                    "value": sorted[rank - 1], "sample_key": self.id,
                    "sample_count": self.values.len(),
                    "reference_unit": if self.unit.is_time() {
                        Some("Us")
                    } else { None },
                    "operation": self.operation,
                });
                if self.unit.is_time() {
                    metric["resolution_ns"] = json!(1000);
                }
                metric
            })
            .collect()
    }
}

/// Correctness facts are set only after actual cleanup and typed assertions.
#[derive(Default)]
pub(super) struct Collection {
    pub series: Vec<Series>,
    pub workload: Map<String, Value>,
    pub correctness: Map<String, Value>,
    pub observations: Map<String, Value>,
}

impl Collection {
    pub fn verified(&mut self, name: &str) {
        self.correctness.insert(name.into(), Value::Bool(true));
    }

    pub fn extend(&mut self, other: Self) {
        self.series.extend(other.series);
        self.workload.extend(other.workload);
        self.correctness.extend(other.correctness);
        self.observations.extend(other.observations);
    }

    pub fn check(&self, samples: usize) -> Result<()> {
        require(!self.series.is_empty(), "producer emitted no samples")?;
        let mut ids = BTreeSet::new();
        for series in &self.series {
            require(ids.insert(&series.id), "duplicate raw sample key")?;
            require(
                series.values.len() == samples,
                &format!("{} has incomplete samples", series.id),
            )?;
            require(
                !series.unit.is_time()
                    || series.values.iter().all(|value| *value > 0),
                &format!("{} contains a zero-duration sample", series.id),
            )?;
        }
        require(
            !self.correctness.is_empty()
                && self.correctness.values().all(|v| v == &json!(true)),
            "producer correctness checks are incomplete",
        )
    }
}

/// Success is emitted after the original application has drained and joined.
pub(super) fn document(
    config: Option<&Config>,
    revision: &str,
    result: &Result<Collection>,
) -> Value {
    let mut workload = json!({
        "samples": config.map(|c| c.samples), "warmup_rounds": WARMUP,
        "sample_work": "each metric's declared fixed operation",
        "sampling": "serial; preallocated collectors; validation outside timing",
    });
    if let Ok(collection) = result {
        workload
            .as_object_mut()
            .expect("workload object")
            .extend(collection.workload.clone());
    }
    let mut output = json!({
        "schema_version": 1,
        "status": if result.is_ok() { "pass" } else { "error" },
        "error": result.as_ref().err().map(ToString::to_string),
        "identity": {
            "scenario_revision": revision,
            "measurement_protocol": "business-samples-v2",
            "workload": workload,
            "build_profile": config.map(|c| c.profile.as_str()),
        },
        "binary_sha256": config.and_then(|c| c.binary_sha256.as_deref()),
        "timing": { "clock": "monotonic", "resolution_ns": 1000,
                    "observation_interval_ns": 0 },
        "metrics": [], "raw_samples_ns": {}, "raw_samples": {},
        "observation_evidence": {},
        "correctness": { "passed": result.is_ok() },
    });
    if let Ok(collection) = result {
        append_samples(&mut output, collection);
    }
    output
}

fn append_samples(output: &mut Value, collection: &Collection) {
    output["observation_evidence"] = json!(collection.observations);
    output["metrics"] = json!(
        collection
            .series
            .iter()
            .flat_map(Series::metrics)
            .collect::<Vec<_>>()
    );
    for series in &collection.series {
        if series.unit.is_time() {
            output["raw_samples_ns"][&series.id] = json!(series.values);
            continue;
        }
        output["raw_samples"][&series.id] = json!({
            "unit": series.unit.name(), "values": series.values,
        });
    }
    output["correctness"]
        .as_object_mut()
        .expect("correctness object")
        .extend(collection.correctness.clone());
}

/// Publish by same-directory rename, retaining the previous complete result.
pub(super) fn write_atomic(path: &Path, document: &Value) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let filename =
        path.file_name().ok_or_else(|| failure("output filename"))?;
    std::fs::create_dir_all(parent).map_err(failure)?;
    let temporary = parent.join(format!(
        ".{}.{}.baseline.tmp",
        filename.to_string_lossy(),
        std::process::id(),
    ));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(failure)?;
    let result = (|| {
        let bytes = serde_json::to_vec_pretty(document).map_err(failure)?;
        file.write_all(&bytes).map_err(failure)?;
        file.sync_all().map_err(failure)?;
        drop(file);
        std::fs::rename(&temporary, path).map_err(failure)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}
