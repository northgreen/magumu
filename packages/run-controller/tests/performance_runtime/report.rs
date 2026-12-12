//! 统一原始样本、nearest-rank 统计与原子结果发布。
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

pub(super) type BenchResult<T> = Result<T, String>;
pub(super) const RESOLUTION_NS: u64 = 1000;

pub(super) struct Settings {
    pub output: PathBuf,
    pub digest: String,
    pub profile: String,
    pub samples: usize,
    pub agents: Vec<usize>,
    pub mode: String,
}

impl Settings {
    pub fn read() -> BenchResult<Self> {
        let output = std::env::var_os("MAGUMU_BASELINE_OUTPUT")
            .map(PathBuf::from)
            .ok_or("configuration: MAGUMU_BASELINE_OUTPUT required")?;
        let digest = std::env::var("MAGUMU_BASELINE_BINARY_SHA256")
            .map_err(|e| format!("configuration.binary_sha256: {e}"))?;
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("configuration.binary_sha256: expected 64 hex".into());
        }
        let profile = std::env::var("MAGUMU_BASELINE_PROFILE")
            .map_err(|e| format!("configuration.build_profile: {e}"))?;
        if profile.trim().is_empty() {
            return Err("configuration.build_profile: empty".into());
        }
        let samples = std::env::var("MAGUMU_BASELINE_SAMPLES")
            .unwrap_or_else(|_| "100".into())
            .parse::<usize>()
            .map_err(|e| format!("configuration.samples: {e}"))?;
        if !(100..=1000).contains(&samples) {
            return Err("configuration.samples: expected 100..=1000".into());
        }
        let mode = std::env::var("MAGUMU_BASELINE_RUNTIME_MODE")
            .unwrap_or_else(|_| "full".into());
        let agents = match mode.as_str() {
            "quick" => vec![1, 2],
            "full" => vec![1, 2, 8],
            _ => return Err("configuration.runtime_mode: quick or full".into()),
        };
        Ok(Self {
            output,
            digest,
            profile,
            samples,
            agents,
            mode,
        })
    }
}

#[derive(Default)]
pub(super) struct Report {
    pub times: BTreeMap<String, Vec<u64>>,
    pub resources: BTreeMap<String, (String, Vec<u64>)>,
    pub evidence: Vec<Value>,
    pub workloads: Vec<Value>,
}

impl Report {
    pub fn time(
        &mut self,
        key: &str,
        from: Instant,
        to: Instant,
    ) -> BenchResult<()> {
        let duration = to
            .checked_duration_since(from)
            .ok_or_else(|| format!("timing.{key}: reversed event order"))?;
        let ns = u64::try_from(duration.as_nanos())
            .map_err(|e| format!("timing.{key}: {e}"))?;
        self.times.entry(key.into()).or_default().push(ns);
        Ok(())
    }

    pub fn quantity(&mut self, key: &str, unit: &str, value: u64) {
        let series = self
            .resources
            .entry(key.into())
            .or_insert_with(|| (unit.into(), vec![]));
        assert_eq!(series.0, unit, "one unit per series");
        series.1.push(value);
    }

    pub fn validate(&self) -> BenchResult<()> {
        for (key, count) in self
            .times
            .iter()
            .map(|(k, v)| (k, v.len()))
            .chain(self.resources.iter().map(|(k, (_, v))| (k, v.len())))
        {
            if count < 100 {
                return Err(format!("samples.{key}: {count} < 100"));
            }
        }
        if self.times.is_empty() || self.evidence.is_empty() {
            return Err(
                "samples: expected timings and identity evidence".into()
            );
        }
        Ok(())
    }

    fn metrics(&self) -> Vec<Value> {
        let mut metrics = Vec::new();
        for (key, values) in &self.times {
            append_metrics(&mut metrics, key, "ns", values);
        }
        for (key, (unit, values)) in &self.resources {
            append_metrics(&mut metrics, key, unit, values);
        }
        metrics
    }

    fn json(&self, settings: &Settings) -> Value {
        let resources: BTreeMap<_, _> = self
            .resources
            .iter()
            .map(|(key, (unit, values))| {
                (key, json!({"unit": unit, "values": values}))
            })
            .collect();
        json!({
            "schema_version": 1,
            "status": "pass",
            "identity": {
                "scenario_revision": "runtime-chain-20261212.3",
                "measurement_protocol": "business-samples-v2",
                "workload": self.workloads,
                "build_profile": settings.profile,
            },
            "binary_sha256": settings.digest,
            "timing": {
                "clock": "monotonic", "resolution_ns": RESOLUTION_NS,
                "observation_interval_ns": 0,
            },
            "metrics": self.metrics(),
            "raw_samples_ns": self.times,
            "raw_samples": resources,
            "correctness": {
                "passed": true, "identity_evidence": self.evidence,
                "journal": "isolated_sqlite_reopened_after_shutdown",
                "cleanup": "client_application_endpoints_and_journal_closed",
            },
        })
    }
}

fn append_metrics(
    metrics: &mut Vec<Value>,
    key: &str,
    unit: &str,
    values: &[u64],
) {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    for (statistic, percentile) in [("p50", 50), ("p95", 95), ("p99", 99)] {
        let mut metric = json!({
            "id": key, "unit": unit, "statistic": statistic,
            "value": sorted[(sorted.len() * percentile).div_ceil(100) - 1],
            "sample_key": key, "sample_count": values.len(),
            "reference_unit": if unit == "ns" { Some("Us") } else { None },
        });
        if unit == "ns" {
            let sampled = key.ends_with("_public_terminal")
                || key.ends_with("_durable_confirmation");
            metric["resolution_ns"] =
                json!(if sampled { 10_000_000 } else { RESOLUTION_NS });
        } else {
            metric["resolution"] = json!(1);
        }
        metrics.push(metric);
    }
}

pub(super) fn require(condition: bool, message: &str) -> BenchResult<()> {
    if !condition {
        return Err(format!("correctness: {message}"));
    }
    Ok(())
}

pub(super) fn publish(
    settings: Option<&Settings>,
    result: BenchResult<Report>,
) -> BenchResult<()> {
    let report = match (settings, result) {
        (Some(settings), Ok(report)) => report.json(settings),
        (_, Err(error)) => json!({
            "schema_version": 1, "status": "error",
            "correctness": {"passed": false},
            "error": {"type": "RuntimeBaselineError", "message": error},
        }),
        _ => return Err("publication: missing parsed settings".into()),
    };
    let path = settings
        .map(|s| s.output.clone())
        .or_else(|| std::env::var_os("MAGUMU_BASELINE_OUTPUT").map(Into::into))
        .ok_or("publication: missing output path")?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("output.parent: {e}"))?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)
        .map_err(|e| format!("output.temporary: {e}"))?;
    serde_json::to_writer_pretty(temporary.as_file_mut(), &report)
        .map_err(|e| format!("output.encode: {e}"))?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|e| format!("output.sync: {e}"))?;
    temporary
        .persist(&path)
        .map_err(|e| format!("output.rename: {e}"))?;
    Ok(())
}
