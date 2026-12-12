//! Shared raw-sample protocol for offline algorithm integration tests.
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf, time::Instant};

pub const WARMUP: usize = 4;

pub struct Report {
    pub samples: usize,
    revision: &'static str,
    profile: String,
    binary: String,
    output: PathBuf,
    times: BTreeMap<String, Vec<u64>>,
    resources: BTreeMap<String, (&'static str, Vec<u64>)>,
}

impl Report {
    pub fn new(revision: &'static str) -> Self {
        let samples = optional("MAGUMU_BASELINE_SAMPLES")
            .unwrap_or_else(|| "100".into())
            .parse::<usize>()
            .expect("MAGUMU_BASELINE_SAMPLES must be an integer");
        assert!((100..=1000).contains(&samples), "samples: 100..=1000");
        let profile =
            optional("MAGUMU_BASELINE_PROFILE").unwrap_or_else(|| "dev".into());
        assert!(!profile.is_empty(), "build profile is empty");
        let binary = optional("MAGUMU_BASELINE_BINARY_SHA256")
            .expect("MAGUMU_BASELINE_BINARY_SHA256 is required");
        assert!(
            binary.len() == 64
                && binary.bytes().all(|byte| byte.is_ascii_hexdigit())
        );
        let output = optional("MAGUMU_BASELINE_OUTPUT")
            .expect("MAGUMU_BASELINE_OUTPUT is required");
        assert!(!output.is_empty(), "output path is empty");
        Self {
            samples,
            revision,
            profile,
            binary,
            output: PathBuf::from(output),
            times: BTreeMap::new(),
            resources: BTreeMap::new(),
        }
    }

    pub fn record(
        &mut self,
        round: usize,
        id: &str,
        ns: u64,
        unit: &'static str,
        value: u64,
    ) {
        assert!(matches!(unit, "bytes" | "count"));
        if round < WARMUP {
            return;
        }
        self.times
            .entry(id.into())
            .or_insert_with(|| Vec::with_capacity(self.samples))
            .push(ns);
        let entry = self
            .resources
            .entry(format!("{id}.{unit}"))
            .or_insert_with(|| (unit, Vec::with_capacity(self.samples)));
        assert_eq!(entry.0, unit);
        entry.1.push(value);
    }

    pub fn finish(self, workload: Value) {
        assert!(!self.times.is_empty());
        let mut metrics = Vec::new();
        let mut raw = serde_json::Map::new();
        for (id, values) in &self.times {
            self.check(values);
            assert!(values.iter().all(|ns| *ns > 0));
            metrics.extend(metric(id, "ns", values));
        }
        for (id, (unit, values)) in &self.resources {
            self.check(values);
            metrics.extend(metric(id, unit, values));
            raw.insert(id.clone(), json!({"unit": unit, "values": values}));
        }
        let document = json!({
            "schema_version": 1, "status": "pass", "error": null,
            "identity": {
                "scenario_revision": self.revision,
                "measurement_protocol": "business-samples-v2",
                "build_profile": self.profile,
                "workload": {
                    "samples": self.samples, "warmup_rounds": WARMUP,
                    "operations_per_sample": 1,
                    "fixture": workload,
                    "validation": "outside timed interval",
                },
            },
            "binary_sha256": self.binary,
            "timing": {"clock": "monotonic", "resolution_ns": 1000,
                "observation_interval_ns": 0},
            "metrics": metrics, "raw_samples_ns": self.times,
            "raw_samples": raw,
            "correctness": {"passed": true, "resources_reclaimed": true},
        });
        publish(self.output, &document);
    }

    fn check(&self, values: &[u64]) {
        assert_eq!(values.len(), self.samples, "incomplete sample series");
    }
}

pub fn timed<T>(operation: impl FnOnce() -> T) -> (u64, T) {
    let start = Instant::now();
    let result = std::hint::black_box(operation());
    let ns = u64::try_from(start.elapsed().as_nanos())
        .expect("elapsed nanoseconds overflow");
    (ns, result)
}

fn optional(name: &str) -> Option<String> {
    match std::env::var(name) {
        Ok(value) => Some(value),
        Err(std::env::VarError::NotPresent) => None,
        Err(error) => panic!("{name}: {error}"),
    }
}

fn metric(id: &str, unit: &str, values: &[u64]) -> Vec<Value> {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    [("p50", 50), ("p95", 95), ("max", 100)]
        .into_iter()
        .map(|(statistic, percentile)| {
            let rank = (sorted.len() * percentile).div_ceil(100);
            let mut result = json!({
                "id": format!("{id}.{statistic}"), "unit": unit,
                "statistic": statistic, "value": sorted[rank - 1],
                "sample_key": id, "sample_count": values.len(),
                "reference_unit": if unit == "ns" {Some("Us")} else {None},
            });
            if unit == "ns" {
                result["resolution_ns"] = json!(1000);
            } else {
                result["resolution"] = json!(1);
                result["direction"] = json!("informational");
            }
            result
        })
        .collect()
}

fn publish(path: PathBuf, document: &Value) {
    use std::io::Write;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    std::fs::create_dir_all(parent).expect("create output directory");
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .expect("create exclusive output staging file");
    let result = (|| -> std::io::Result<()> {
        file.write_all(&serde_json::to_vec_pretty(document)?)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, &path)
    })();
    if result.is_err() {
        std::fs::remove_file(&temporary).expect("remove failed staging file");
    }
    result.expect("publish algorithm baseline");
}
