//! TLS destruction proves core/UI/worker joins precede final code release.

use super::{Result, require};
use composition_compat::{Effect, Value};
use composition_core::{
    Activation, BoxFuture, Component, ComponentSpec, Context, Step, View,
};
use composition_host::Application;
use std::{
    cell::RefCell,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

pub(super) const EXPECTED_THREADS: u64 = 4;

#[derive(Default)]
struct Counters {
    exited: AtomicU64,
    code_released: AtomicBool,
    joined_before_release: AtomicBool,
    premature_release: AtomicBool,
}

struct Exit(Arc<Counters>);
impl Drop for Exit {
    fn drop(&mut self) {
        if self.0.code_released.load(Ordering::Acquire) {
            self.0.premature_release.store(true, Ordering::Release);
        }
        self.0.exited.fetch_add(1, Ordering::AcqRel);
    }
}

struct Code(Arc<Counters>);
impl Drop for Code {
    fn drop(&mut self) {
        let joined = self.0.exited.load(Ordering::Acquire) == EXPECTED_THREADS;
        self.0
            .joined_before_release
            .store(joined, Ordering::Release);
        self.0.code_released.store(true, Ordering::Release);
    }
}

thread_local! {
    static EXIT: RefCell<Option<Exit>> = const { RefCell::new(None) };
}

fn observe(state: Arc<Counters>) {
    EXIT.with_borrow_mut(|slot| *slot = Some(Exit(state)));
}

struct CoreProbe(Arc<Counters>);
impl Activation for CoreProbe {
    fn next(
        &mut self,
        _: Context,
    ) -> BoxFuture<'_, composition_core::Result<Step>> {
        Box::pin(async move {
            observe(self.0.clone());
            Ok(Step::done())
        })
    }
}

pub(super) struct Probe(Arc<Counters>);
impl Probe {
    pub fn joined_threads(&self) -> u64 {
        self.0.exited.load(Ordering::Acquire)
    }

    pub fn check(&self) -> Result<()> {
        require(
            self.joined_threads() == EXPECTED_THREADS,
            "shutdown returned before all four thread TLS destructors ran",
        )?;
        require(
            self.0.code_released.load(Ordering::Acquire),
            "shutdown retained the final code lease",
        )?;
        require(
            self.0.joined_before_release.load(Ordering::Acquire)
                && !self.0.premature_release.load(Ordering::Acquire),
            "final code lease released before a core/UI/worker thread exited",
        )
    }
}

pub(super) async fn attach(app: &Application) -> Result<Probe> {
    let state = Arc::new(Counters::default());
    app.retain_execution_code(Code(state.clone())).await?;
    let core = state.clone();
    app.mount(
        Component::new(
            "baseline.core.thread.exit",
            ComponentSpec::new(),
            move || CoreProbe(core.clone()),
        ),
        View::default(),
    )
    .await?;
    let caller = app.scope_root("baseline.thread.exit.owner", vec![]).await?;
    let workers = app
        .workers()
        .ok_or_else(|| super::failure("startup has no workers"))?;
    require(
        workers.len() == 2,
        "startup must create two ordinary workers",
    )?;
    for worker in workers {
        let state = state.clone();
        caller
            .context()
            .execute(worker.dispatcher(), move |_| {
                Box::pin(async move {
                    observe(state);
                    Ok(Effect::read(Value::Null))
                })
            })
            .await?;
    }
    caller.close().await?;
    attach_ui(app, state.clone()).await?;
    Ok(Probe(state))
}

async fn attach_ui(app: &Application, state: Arc<Counters>) -> Result<()> {
    let ui = app.ui_domain().await?;
    require(
        ui.belongs_to(app),
        "UI domain belongs to another application",
    )?;
    let identity = ui
        .run(move |local| {
            Box::pin(async move {
                observe(state);
                Ok(local.instance_id().to_owned())
            })
        })
        .await?;
    require(
        identity == app.instance_id(),
        "UI view changed application identity",
    )?;
    let core = app.control_thread_id().ok_or_else(|| {
        super::failure("interactive application has no core thread")
    })?;
    require(
        core != ui.thread_id(),
        "core and UI unexpectedly share a thread",
    )
}
