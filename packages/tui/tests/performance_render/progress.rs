//! Retain completed render observations when later work or cleanup fails.

use super::{
    Result,
    report::{self, Collection, Series, Unit, WARMUP},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

#[derive(Clone, Default)]
pub(super) struct Progress(Arc<Mutex<Collection>>);

impl Progress {
    pub fn publish(&self, collection: Collection) {
        self.0
            .lock()
            .expect("render progress lock")
            .extend(collection);
    }

    pub fn check(&self, samples: usize) -> Result<()> {
        self.0.lock().expect("render progress lock").check(samples)
    }

    pub fn document(
        &self,
        config: Option<&report::Config>,
        result: &Result<()>,
    ) -> Value {
        let collection =
            std::mem::take(&mut *self.0.lock().expect("render progress lock"));
        let mut document =
            report::document(config, "managed-render-v3", &Ok(collection));
        document["status"] =
            json!(if result.is_ok() { "pass" } else { "error" });
        document["error"] =
            json!(result.as_ref().err().map(ToString::to_string));
        document["correctness"]["passed"] = json!(result.is_ok());
        document["partial"] = json!(result.is_err());
        document
    }
}

/// Delay conversion to the shared report until the actual population is known.
#[derive(Default)]
pub(super) struct Samples {
    series: BTreeMap<String, (Unit, String, Vec<u64>)>,
    pub evidence: Vec<Value>,
}

impl Samples {
    pub fn record(
        &mut self,
        round: usize,
        suffix: &str,
        unit: Unit,
        operation: &str,
        value: u64,
    ) {
        if round < WARMUP {
            return;
        }
        self.series
            .entry(format!("ui.backend_busy.{suffix}"))
            .or_insert_with(|| (unit, operation.into(), Vec::new()))
            .2
            .push(value);
    }

    pub fn collection(self, evidence_key: &str) -> Collection {
        let mut collection = Collection::default();
        for (id, (unit, operation, values)) in self.series {
            let mut series = Series::new(id, unit, operation, values.len());
            for value in values {
                series.record(WARMUP, value);
            }
            collection.series.push(series);
        }
        collection
            .observations
            .insert(evidence_key.into(), json!(self.evidence));
        collection
    }
}
