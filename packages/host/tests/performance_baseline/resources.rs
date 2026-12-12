//! Repeated mount/call/retire cycles use stable contracts and owned cleanup.

use super::{
    Result, allocator,
    measurement::{self, CallSamples},
    report::{Collection, Series, Unit, WARMUP},
    require,
    service::{self, Payload},
};
use composition_compat::{ComponentValue, Effect, GuestContext, Value};
use composition_core::{Component, View};
use composition_host::Application;
use serde_json::json;

struct State {
    heap: u64,
    endpoints: u64,
    fibers: u64,
    threads: Option<u64>,
}

pub(super) async fn sample(
    app: &Application,
    samples: usize,
) -> Result<Collection> {
    eprintln!("core baseline: mount/call/retire retention, {samples} samples");
    app.interfaces()
        .declare_contract(service::contract("cycle"))?;
    let observer = app.scope_root("baseline.cycle.observer", vec![]).await?;
    flush_releases(app, &observer.context()).await?;
    let mut cycle = CallSamples::new(
        "core.mount_call_retire",
        "mount prepared component; resolve and call strict DTO; close scope; retire tree",
        samples,
    );
    let mut retained = RetainedSamples::new(samples);
    let expected = state(app).await?;
    let mut baseline_heap = None;
    for round in 0..samples + WARMUP {
        let component = service::component(app, "cycle", round as u64)?;
        let payload = Payload::new(service::SMALL_BYTES, round);
        let arguments = vec![payload.clone().into_value()?];
        let (observation, value) = measurement::measure(one_cycle(
            app,
            &observer.context(),
            component,
            arguments,
        ))
        .await;
        payload.check(value?)?;
        drop(payload);
        let current = state(app).await?;
        require(
            current.endpoints == expected.endpoints,
            "mount/retire cycle retained an executor endpoint",
        )?;
        require(
            current.fibers == expected.fibers,
            "mount/retire cycle retained a core fiber",
        )?;
        if round + 1 == WARMUP {
            baseline_heap = Some(current.heap);
        }
        retained.record(round, &current, &expected, baseline_heap);
        cycle.record(round, observation);
    }
    observer.close().await?;
    let mut collection = Collection {
        series: cycle.into_series(),
        ..Collection::default()
    };
    collection.series.extend(retained.into_series());
    collection.workload.insert("mount_retire_cycles".into(), json!({
        "contract": "baseline.cycle/v1; declared once before warmup",
        "allocation_source": "System global allocator, process live requested bytes",
        "retained_heap": "positive delta from final warmup; collectors preallocated",
        "endpoints": "LocalExecutor.live_endpoints after explicit tree removal",
        "fibers": "Application.status after explicit tree removal",
        "threads": if cfg!(target_os = "linux") { Some("/proc/self/task") }
            else { None },
        "thread_residual": "positive delta from pre-cycle process thread count",
        "release_queue": "managed same-executor barrier after retire; included in cycle timing",
    }));
    collection.verified("mount_retire_no_endpoint_growth");
    collection.verified("mount_retire_no_fiber_growth");
    Ok(collection)
}

async fn one_cycle(
    app: &Application,
    observer: &GuestContext,
    component: Component,
    arguments: Vec<Value>,
) -> Result<Value> {
    let root = app.mount(component, View::default()).await?;
    let interface = service::contract("cycle").interface.key();
    let caller = app
        .scope_root("baseline.mount.caller", vec![interface.clone()])
        .await?;
    let object = caller.require(&interface).await?;
    let result = caller.call(&object, "echo", arguments).await;
    drop(object);
    caller.close().await?;
    app.retire(root).await?;
    flush_releases(app, observer).await?;
    result
}

/// FIFO managed execution acknowledges queued Endpoint::Drop release commands.
async fn flush_releases(
    app: &Application,
    observer: &GuestContext,
) -> Result<()> {
    observer
        .execute(app.executor().dispatcher(), |_| {
            Box::pin(async { Ok(Effect::read(Value::Null)) })
        })
        .await?;
    Ok(())
}

async fn state(app: &Application) -> Result<State> {
    let fibers = app.status().await?.fibers.len() as u64;
    let endpoints = app.executor().live_endpoints() as u64;
    let threads = process_threads()?;
    Ok(State {
        heap: allocator::snapshot()[2],
        fibers,
        endpoints,
        threads,
    })
}

/// OS counts are supplementary; public endpoint/fiber counts work on all hosts.
#[cfg(target_os = "linux")]
pub(super) fn process_threads() -> Result<Option<u64>> {
    let mut count = 0;
    for entry in std::fs::read_dir("/proc/self/task").map_err(super::failure)? {
        entry.map_err(super::failure)?;
        count += 1;
    }
    Ok(Some(count))
}

#[cfg(not(target_os = "linux"))]
pub(super) fn process_threads() -> Result<Option<u64>> {
    Ok(None)
}

struct RetainedSamples {
    heap: Series,
    growth: Series,
    endpoints: Series,
    fibers: Series,
    threads: Option<Series>,
}

impl RetainedSamples {
    fn new(samples: usize) -> Self {
        let series = |name, unit, operation| {
            Series::new(
                format!("core.mount_retire.{name}"),
                unit,
                operation,
                samples,
            )
        };
        Self {
            heap: series("live_heap_bytes", Unit::Bytes,
                "absolute process live requested heap after cycle cleanup"),
            growth: series("retained_live_heap_bytes", Unit::Bytes,
                "positive process live heap delta from final warmup"),
            endpoints: series("endpoints_remaining", Unit::Count,
                "endpoints above pre-cycle count after explicit retire"),
            fibers: series("fibers_remaining", Unit::Count,
                "fibers above pre-cycle count after explicit retire"),
            threads: cfg!(target_os = "linux").then(|| series(
                "threads_remaining", Unit::Count,
                "process threads above pre-cycle count after explicit retire")),
        }
    }

    fn record(
        &mut self,
        round: usize,
        current: &State,
        expected: &State,
        baseline_heap: Option<u64>,
    ) {
        self.heap.record(round, current.heap);
        self.growth.record(
            round,
            current
                .heap
                .saturating_sub(baseline_heap.unwrap_or(current.heap)),
        );
        self.endpoints.record(
            round,
            current.endpoints.saturating_sub(expected.endpoints),
        );
        self.fibers
            .record(round, current.fibers.saturating_sub(expected.fibers));
        if let (Some(series), Some(current), Some(expected)) =
            (&mut self.threads, current.threads, expected.threads)
        {
            series.record(round, current.saturating_sub(expected));
        }
    }

    fn into_series(self) -> Vec<Series> {
        let mut series =
            vec![self.heap, self.growth, self.endpoints, self.fibers];
        series.extend(self.threads);
        series
    }
}
