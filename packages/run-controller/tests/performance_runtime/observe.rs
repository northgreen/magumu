//! 只观测生产事实确认日志及公开事件流。
use super::report::{BenchResult, require};
use magumu_run_controller::{Client, EventKind, Id};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio_util::sync::CancellationToken;
use tracing::field::{Field, Visit};
use tracing_subscriber::{Layer, layer::Context};

#[derive(Clone, Debug)]
pub(super) struct Fact {
    pub at: Instant,
    pub ordinal: u64,
    pub kind: u64,
}

#[derive(Default)]
pub(super) struct Observations {
    pub facts: BTreeMap<Id, Vec<Fact>>,
    pub first_text: BTreeMap<Id, Instant>,
    pub text: BTreeMap<Id, String>,
    pub error: Option<String>,
}

#[derive(Clone, Default)]
pub(super) struct Observer(pub Arc<Mutex<Observations>>);

#[derive(Default)]
struct Fields {
    event: String,
    run: Option<u64>,
    ordinal: Option<u64>,
    kind: Option<u64>,
}

impl Visit for Fields {
    fn record_u64(&mut self, field: &Field, value: u64) {
        match field.name() {
            "run" => self.run = Some(value),
            "ordinal" => self.ordinal = Some(value),
            "fact_kind" => self.kind = Some(value),
            _ => {}
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "event" {
            self.event = value.into();
        }
    }

    fn record_debug(&mut self, _: &Field, _: &dyn std::fmt::Debug) {}
}

impl<S: tracing::Subscriber> Layer<S> for Observer {
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        if fields.event != "kernel_fact_confirmed" {
            return;
        }
        let mut observations = self.0.lock().expect("observation lock");
        let (Some(run), Some(ordinal), Some(kind)) =
            (fields.run, fields.ordinal, fields.kind)
        else {
            observations.error = Some("trace: missing fact identity".into());
            return;
        };
        observations.facts.entry(run).or_default().push(Fact {
            at: Instant::now(),
            ordinal,
            kind,
        });
    }
}

impl Observer {
    pub fn listen(
        &self,
        client: &Client,
        stop: CancellationToken,
    ) -> tokio::task::JoinHandle<()> {
        let observer = self.clone();
        let mut events = client.subscribe();
        tokio::spawn(async move {
            loop {
                let event = tokio::select! {
                    biased;
                    event = events.recv() => event,
                    _ = stop.cancelled() => break,
                };
                match event {
                    Ok(event) => observer.receive(event.kind),
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        break;
                    }
                    Err(error) => {
                        observer.0.lock().expect("observation lock").error =
                            Some(format!("public_observer: {error}"));
                        break;
                    }
                }
            }
        })
    }

    fn receive(&self, kind: EventKind) {
        let EventKind::TextDelta { run, text } = kind else {
            return;
        };
        let mut observations = self.0.lock().expect("observation lock");
        observations
            .first_text
            .entry(run)
            .or_insert_with(Instant::now);
        observations.text.entry(run).or_default().push_str(&text);
    }

    pub fn facts(&self, run: Id) -> BenchResult<Vec<Fact>> {
        let observations = self.0.lock().map_err(|e| e.to_string())?;
        if let Some(error) = &observations.error {
            return Err(error.clone());
        }
        let facts = observations
            .facts
            .get(&run)
            .ok_or_else(|| format!("trace.run.{run}: missing facts"))?;
        require(
            facts
                .iter()
                .enumerate()
                .all(|(i, f)| f.ordinal == i as u64 + 1),
            "fact ordinal and Run association",
        )?;
        require(
            facts.last().is_some_and(|f| f.kind == 3),
            "Drained confirmed",
        )?;
        Ok(facts.clone())
    }

    pub fn first_text(&self, run: Id) -> BenchResult<Instant> {
        self.0
            .lock()
            .map_err(|e| e.to_string())?
            .first_text
            .get(&run)
            .copied()
            .ok_or_else(|| format!("observer.run.{run}: no text"))
    }

    pub fn text(&self, run: Id) -> BenchResult<String> {
        self.0
            .lock()
            .map_err(|e| e.to_string())?
            .text
            .get(&run)
            .cloned()
            .ok_or_else(|| format!("observer.run.{run}: no text"))
    }
}
