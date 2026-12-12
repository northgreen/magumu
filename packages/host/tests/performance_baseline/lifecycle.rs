//! Startup, joined shutdown and cancellation of accepted managed calls.

use super::{
    Result, allocator, finish, joined,
    measurement::{self, CallSamples, Observation},
    report::{Collection, Series, Unit, WARMUP},
    require, resources, shutdown_checked,
    thread_probe::{self, Probe},
};
use composition_compat::{
    Contract, Effect, Error, InterfaceId, Method, Object, Shape, Value,
};
use composition_host::{Application, ExecutionSettings};
use serde_json::json;
use std::{collections::BTreeMap, sync::Arc};
use tokio::{sync::Notify, task::JoinHandle};

struct Prepared {
    probe: Probe,
    call: Option<JoinHandle<Result<Value>>>,
}

struct Round {
    startup: Observation,
    shutdown: Observation,
    joined: u64,
    process_threads_remaining: Option<u64>,
    live_heap: u64,
}

pub(super) async fn sample(samples: usize) -> Result<Collection> {
    let mut collection = Collection::default();
    for cancelled in [false, true] {
        let mode = if cancelled { "cancel_active" } else { "normal" };
        eprintln!(
            "core baseline: {mode} startup and joined shutdown, {samples} samples"
        );
        collection
            .series
            .extend(sample_mode(cancelled, mode, samples).await?);
    }
    collection.workload.insert("lifecycle".into(), json!({
        "application": "one new_interactive identity per round; serial rounds",
        "startup": "construct dedicated core + start root + two workers + UI domain",
        "shutdown": "Application.shutdown; drain tree and compute; executor close; thread joins",
        "ordinary_workers": 2, "dedicated_core_threads": 1, "ui_threads": 1,
        "join_proof": "four TLS destructors precede retained final code guard Drop",
        "active_call": "accepted core-managed Object waits on application cancellation",
        "cancel_error": "original composition_compat::Error::Closed",
        "process_threads": if cfg!(target_os = "linux") {
            Some("/proc/self/task; positive after-shutdown delta")
        } else { None },
    }));
    collection.verified("application_shutdown_joined");
    collection.verified("all_threads_joined_before_code_release");
    collection.verified("active_call_cancelled_and_original_error_preserved");
    collection.verified("shutdown_endpoints_zero_and_compute_drained");
    collection.verified("ui_and_core_share_application_identity");
    Ok(collection)
}

async fn sample_mode(
    cancelled: bool,
    mode: &str,
    samples: usize,
) -> Result<Vec<Series>> {
    let mut startup = CallSamples::new(
        &format!("lifecycle.{mode}.startup"),
        "interactive application construction through all domains ready",
        samples,
    );
    let mut shutdown = CallSamples::new(
        &format!("lifecycle.{mode}.shutdown"),
        "root cancellation through actual tree drain and all thread joins",
        samples,
    );
    let mut joined = Series::new(
        format!("lifecycle.{mode}.joined_threads"),
        Unit::Count,
        "actual TLS destructor count at shutdown return",
        samples,
    );
    let mut remaining = Series::new(
        format!("lifecycle.{mode}.threads_remaining"),
        Unit::Count,
        "owned core/UI/worker threads remaining after shutdown",
        samples,
    );
    let mut heap = Series::new(
        format!("lifecycle.{mode}.live_heap_after_drop"),
        Unit::Bytes,
        "process live requested heap after joined shutdown and app drop",
        samples,
    );
    let mut retained = Series::new(
        format!("lifecycle.{mode}.retained_live_heap"),
        Unit::Bytes,
        "positive after-drop heap delta from final warmup round",
        samples,
    );
    let mut baseline_heap = 0;
    let mut process = cfg!(target_os = "linux").then(|| Series::new(
        format!("lifecycle.{mode}.process_threads_remaining"), Unit::Count,
        "positive process thread delta after explicit shutdown and application drop",
        samples));
    for round in 0..samples + WARMUP {
        let result = one_round(cancelled).await?;
        if round + 1 == WARMUP {
            baseline_heap = result.live_heap;
        }
        heap.record(round, result.live_heap);
        retained.record(round, result.live_heap.saturating_sub(baseline_heap));
        startup.record(round, result.startup);
        shutdown.record(round, result.shutdown);
        joined.record(round, result.joined);
        remaining.record(
            round,
            thread_probe::EXPECTED_THREADS.saturating_sub(result.joined),
        );
        if let (Some(series), Some(value)) =
            (&mut process, result.process_threads_remaining)
        {
            series.record(round, value);
        }
    }
    let mut series = startup.into_series();
    series.extend(shutdown.into_series());
    series.extend([joined, remaining, heap, retained]);
    series.extend(process);
    Ok(series)
}

/// The owner always performs shutdown, including a failed or panicked setup.
async fn one_round(cancelled: bool) -> Result<Round> {
    let before_threads = resources::process_threads()?;
    let (startup, app) = measurement::measure(create()).await;
    let app = app?;
    let setup_app = app.clone();
    let setup = joined(tokio::task::spawn_local(async move {
        let probe = thread_probe::attach(&setup_app).await?;
        let call = if cancelled {
            Some(active_call(&setup_app).await?)
        } else {
            None
        };
        Ok(Prepared { probe, call })
    }))
    .await;
    let (shutdown, closed) = measurement::measure(shutdown_checked(&app)).await;
    let prepared = finish(setup, closed)?;
    if let Some(call) = prepared.call {
        let result = call
            .await
            .map_err(|error| Error::Panicked(error.to_string()))?;
        require(
            matches!(result, Err(Error::Closed)),
            "accepted cancelled call lost its original Closed error",
        )?;
    }
    prepared.probe.check()?;
    let joined = prepared.probe.joined_threads();
    drop((prepared.probe, app));
    let process_threads_remaining = before_threads
        .zip(resources::process_threads()?)
        .map(|(before, after)| after.saturating_sub(before));
    let live_heap = allocator::snapshot()[2];
    Ok(Round {
        startup,
        shutdown,
        joined,
        process_threads_remaining,
        live_heap,
    })
}

async fn create() -> Result<Application> {
    let app = Application::new_interactive().await?;
    let initializing = app.clone();
    let result = joined(tokio::task::spawn_local(async move {
        initializing.start().await?;
        initializing
            .configure_execution(ExecutionSettings {
                workers: 2,
                cpu_concurrency: 1,
                ..ExecutionSettings::default()
            })
            .await?;
        initializing.ui_domain().await?;
        Ok(())
    }))
    .await;
    if result.is_err() {
        return finish(
            result.map(|_| app.clone()),
            shutdown_checked(&app).await,
        );
    }
    Ok(app)
}

fn contract() -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "baseline".into(),
            name: "cancel_wait".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "wait".into(),
            Method {
                arguments: vec![],
                output: Shape::Null,
            },
        )]),
    }
}

/// Notify anchors actual handler entry before the shutdown clock starts.
async fn active_call(app: &Application) -> Result<JoinHandle<Result<Value>>> {
    let entered = Arc::new(Notify::new());
    let readiness = entered.clone();
    let cancellation = app.cancellation();
    let service = app
        .provide(contract(), move |owner, executor| {
            let (entered, cancellation) =
                (entered.clone(), cancellation.clone());
            Box::pin(async move {
                Object::export(&executor, owner, contract(), move |_, _, _| {
                    let (entered, cancellation) =
                        (entered.clone(), cancellation.clone());
                    Box::pin(async move {
                        entered.notify_one();
                        cancellation.cancelled().await;
                        Ok(Effect::failed(Error::Closed, None))
                    })
                })
            })
        })
        .await?;
    let caller = app
        .scope_root("baseline.cancel.caller", vec![service.interface.clone()])
        .await?;
    let object = caller.require(&service.interface).await?;
    let task = tokio::task::spawn_local(async move {
        caller.call(&object, "wait", vec![]).await
    });
    super::bounded(async {
        readiness.notified().await;
        Ok(())
    })
    .await?;
    require(
        !task.is_finished(),
        "cancellation call completed before shutdown",
    )?;
    Ok(task)
}
