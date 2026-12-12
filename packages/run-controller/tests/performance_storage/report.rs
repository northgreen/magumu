//! Raw samples and business-samples-v2 envelope, independent of other crates.
use serde_json::{Value, json};
use std::{collections::BTreeMap, future::Future, io::Write, path::Path};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub const BUDGET: usize = 256 * 1024 * 1024;

pub struct Config {
    output: std::path::PathBuf,
    scale: String,
    profile: String,
    digest: Option<String>,
    requested_samples: usize,
}

impl Config {
    pub fn read() -> Result<Self> {
        let output = std::env::var_os("MAGUMU_BASELINE_OUTPUT")
            .ok_or("MAGUMU_BASELINE_OUTPUT is required")?
            .into();
        let scale = optional("MAGUMU_BASELINE_SCALE")?
            .unwrap_or_else(|| "quick".into());
        if !matches!(scale.as_str(), "quick" | "full") {
            return Err("MAGUMU_BASELINE_SCALE must be quick or full".into());
        }
        let profile = optional("MAGUMU_BASELINE_PROFILE")?
            .unwrap_or_else(|| "dev".into());
        if profile.is_empty() {
            return Err("build profile must be nonempty".into());
        }
        let digest = optional("MAGUMU_BASELINE_BINARY_SHA256")?;
        if let Some(hash) = &digest
            && (hash.len() != 64
                || !hash.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err("binary digest must have 64 hexadecimal digits".into());
        }
        Ok(Self {
            output,
            scale,
            profile,
            digest,
            requested_samples: requested_samples()?,
        })
    }

    pub fn scales(&self) -> &'static [usize] {
        match self.scale.as_str() {
            "quick" => &[1000, 10000],
            "full" => &[1000, 10000, 100000],
            _ => unreachable!("scale parsed at entry"),
        }
    }
}

fn requested_samples() -> Result<usize> {
    let Some(value) = optional("MAGUMU_BASELINE_SAMPLES")? else {
        return Ok(100);
    };
    value
        .parse::<usize>()
        .ok()
        .filter(|count| (100..=1000).contains(count))
        .ok_or_else(|| {
            "MAGUMU_BASELINE_SAMPLES must be an integer in 100..=1000".into()
        })
}

fn optional(name: &str) -> Result<Option<String>> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

struct Series {
    unit: &'static str,
    operation: &'static str,
    values: Vec<u64>,
}

pub struct Samples {
    series: BTreeMap<String, Series>,
    cleanup: Cleanup,
    requested: usize,
}

#[derive(Default)]
struct Cleanup {
    created: usize,
    closed: usize,
    endpoints: usize,
}

impl Samples {
    pub fn new(config: &Config) -> Self {
        Self {
            series: BTreeMap::new(),
            cleanup: Cleanup::default(),
            requested: config.requested_samples,
        }
    }

    pub fn requested(&self) -> usize {
        self.requested
    }

    pub fn application_created(&mut self) {
        self.cleanup.created += 1;
    }

    pub fn application_closed(&mut self, endpoints: usize) {
        self.cleanup.closed += 1;
        self.cleanup.endpoints = self.cleanup.endpoints.max(endpoints);
    }

    pub fn ensure_drained(&self) -> Result<()> {
        if self.cleanup.created != self.cleanup.closed
            || self.cleanup.endpoints != 0
        {
            return Err("managed Application cleanup is incomplete".into());
        }
        Ok(())
    }
    pub fn record(
        &mut self,
        scale: usize,
        id: &str,
        unit: &'static str,
        operation: &'static str,
        value: u64,
    ) {
        let series = self
            .series
            .entry(format!("storage.{scale}.{id}"))
            .or_insert_with(|| Series {
                unit,
                operation,
                values: Vec::with_capacity(self.requested),
            });
        assert_eq!(series.unit, unit);
        assert_eq!(series.operation, operation);
        series.values.push(value);
    }

    pub fn check(&self) -> Result<()> {
        self.ensure_drained()?;
        if self.series.is_empty() {
            return Err("no storage observations collected".into());
        }
        for (id, series) in &self.series {
            if series.values.len() != self.requested {
                return Err(format!(
                    "{id} needs exactly {} observations, got {}",
                    self.requested,
                    series.values.len()
                )
                .into());
            }
            if series.unit == "ns" && series.values.contains(&0) {
                return Err(format!("{id} has a zero duration").into());
            }
        }
        Ok(())
    }

    pub fn time(&mut self, scale: usize, id: &str, op: &'static str, ns: u64) {
        self.record(scale, id, "ns", op, ns);
    }

    pub fn bytes(&mut self, scale: usize, id: &str, bytes: usize) {
        self.record(
            scale,
            id,
            "bytes",
            "actual returned logical payload bytes",
            bytes as u64,
        );
    }

    pub fn count(&mut self, scale: usize, id: &str, count: usize) {
        self.record(
            scale,
            id,
            "count",
            "actual returned or verified item count",
            count as u64,
        );
    }
}

#[allow(dead_code)] // Synchronous private probe uses this entry.
pub fn catch<T>(operation: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(operation))
        .unwrap_or_else(|panic| Err(panic_error(panic)))
}

pub async fn catch_async<T>(
    operation: impl Future<Output = Result<T>>,
) -> Result<T> {
    use futures_util::FutureExt;
    std::panic::AssertUnwindSafe(operation)
        .catch_unwind()
        .await
        .unwrap_or_else(|panic| Err(panic_error(panic)))
}

fn panic_error(
    panic: Box<dyn std::any::Any + Send>,
) -> Box<dyn std::error::Error> {
    let message = panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| panic.downcast_ref::<&str>().copied())
        .unwrap_or("non-string panic payload");
    format!("storage validation panic: {message}").into()
}

pub fn timed<T>(operation: impl FnOnce() -> T) -> (u64, T) {
    let start = std::time::Instant::now();
    let value = operation();
    (
        start
            .elapsed()
            .as_nanos()
            .try_into()
            .expect("duration fits u64"),
        value,
    )
}

pub async fn timed_async<T>(operation: impl Future<Output = T>) -> (u64, T) {
    let start = std::time::Instant::now();
    let value = operation.await;
    (
        start
            .elapsed()
            .as_nanos()
            .try_into()
            .expect("duration fits u64"),
        value,
    )
}

fn metric(id: &str, series: &Series, statistic: &str, percent: usize) -> Value {
    let mut sorted = series.values.clone();
    sorted.sort_unstable();
    let mut metric = json!({
        "id": format!("{id}.{statistic}"), "unit": series.unit,
        "statistic": statistic, "value": sorted[(sorted.len()*percent).div_ceil(100)-1],
        "sample_key": id, "sample_count": series.values.len(),
        "reference_unit": if series.unit == "ns" { Some("Us") } else { None },
        "operation": series.operation,
    });
    if series.unit == "ns" {
        metric["resolution_ns"] = json!(1000);
    }
    metric
}

pub fn write(
    config: &Config,
    samples: &Samples,
    result: &Result<()>,
) -> Result<()> {
    atomic(&config.output, &document(config, samples, result))
}

#[allow(dead_code)] // Used by the separately compiled private ignored probe.
pub fn write_probe(
    config: &Config,
    samples: &Samples,
    result: &Result<()>,
) -> Result<()> {
    let mut value = document(config, samples, result);
    value["identity"]["scenario_revision"] =
        json!("sqlite-private-body-pages-v2");
    value["identity"]["workload"] = json!({
        "scale": config.scale, "populations": config.scales(),
        "seed": super::fixture::SEED, "samples": config.requested_samples,
        "operations_per_sample": 1, "warmup_rounds": 0,
        "generator_budget_bytes": BUDGET, "chunk_bytes": 4096,
        "body_bytes": 1048576, "body_page_bytes": 8192,
        "access": "private ignored HistoryStore probe; synchronous reads",
        "positions": "first and last 8KiB page in one 1MiB body",
        "reset": "one isolated SQLite per population; stable frozen waterline",
        "cache": "warm OS cache; SQLite connection retained except reopen samples",
    });
    atomic(&config.output, &value)
}

fn document(config: &Config, samples: &Samples, result: &Result<()>) -> Value {
    let mut document = json!({
        "schema_version": 1,
        "status": if result.is_ok() { "pass" } else { "error" },
        "error": result.as_ref().err().map(ToString::to_string),
        "binary_sha256": config.digest,
        "identity": {
            "scenario_revision": "sqlite-storage-v4",
            "measurement_protocol": "business-samples-v2",
            "build_profile": config.profile,
            "workload": {
                "scale": config.scale, "populations": config.scales(),
                "messages_and_mail_per_population": true,
                "seed": super::fixture::SEED, "samples": config.requested_samples,
                "warmup_rounds": 0, "operations_per_sample": 1,
                "generator_budget_bytes": BUDGET,
                "body_bytes": 8192, "body_page_bytes": 8192,
                "body_positions": "first and last message; one complete page each",
                "directory_items": 16, "directory_bytes": 8192,
                "cache": "OS page cache retained; SQLite connections reopened",
                "reset": concat!(
                    "init uses an empty path; migrations copy one legacy JSONL seed; ",
                    "steady and managed samples copy closed SQLite seeds"
                ),
                "managed_start": concat!(
                    "exact starting views and table counts checked each round; ",
                    "full directory walk once on the first copy per population"
                ),
                "single_update": "one Mail text changed; full Snapshot diff adapter",
                "steady_open_state": "idle fixture; recovery routine with unchanged root",
                "read_latest": "read-only full Snapshot restore; recovery transitions excluded",
                "checkpoint": "SetSupervisor(true) once per fresh Application; durable root and generation delta verified",
            },
        },
        "timing": {"clock": "monotonic", "resolution_ns": 1000,
                   "observation_interval_ns": 0},
        "metrics": [], "raw_samples_ns": {}, "raw_samples": {},
        "correctness": {
            "passed": result.is_ok(),
            "managed_applications_created": samples.cleanup.created,
            "managed_applications_closed": samples.cleanup.closed,
            "live_endpoints_after_shutdown_max": samples.cleanup.endpoints,
            "application_shutdown_joined": samples.ensure_drained().is_ok(),
        },
    });
    let mut metrics = Vec::new();
    for (id, series) in &samples.series {
        if series.values.len() == config.requested_samples {
            for (stat, percentile) in
                [("median", 50), ("p95", 95), ("max", 100)]
            {
                metrics.push(metric(id, series, stat, percentile));
            }
        }
        if series.unit == "ns" {
            document["raw_samples_ns"][id] = json!(series.values);
        } else {
            document["raw_samples"][id] = json!({
                "unit": series.unit, "values": series.values,
            });
        }
    }
    document["metrics"] = json!(metrics);
    document
}

fn atomic(path: &Path, document: &Value) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&mut temporary, document)?;
    temporary.flush()?;
    temporary.as_file().sync_all()?;
    temporary.persist(path)?;
    Ok(())
}
