//! 默认关闭的有界方法级校验计数，只记录身份、耗时与遍历节点数。
use super::InterfaceId;
use std::{
    cell::Cell,
    collections::BTreeMap,
    sync::{Mutex, OnceLock},
    time::Instant,
};
thread_local! {
    static VISITS: Cell<u64> = const { Cell::new(0) };
}
static ENABLED: OnceLock<bool> = OnceLock::new();
static METHODS: Mutex<BTreeMap<String, Totals>> = Mutex::new(BTreeMap::new());
#[derive(Default)]
struct Totals {
    calls: u64,
    micros: u128,
    visits: u64,
}
pub(super) fn enabled() -> bool {
    *ENABLED.get_or_init(|| std::env::var_os("MAGUMU_PERF").is_some())
}
pub(super) fn visit() {
    if enabled() {
        VISITS.with(|v| v.set(v.get() + 1));
    }
}
pub(super) struct Sample {
    started: Instant,
    before: u64,
}
impl Sample {
    pub(super) fn start() -> Option<Self> {
        enabled().then(|| Self {
            started: Instant::now(),
            before: VISITS.with(Cell::get),
        })
    }
    pub(super) fn finish(self, interface: &InterfaceId, method: &str) {
        let visits = VISITS.with(Cell::get) - self.before;
        let mut methods = METHODS.lock().expect("output metrics");
        let key =
            format!("{}.{}.{}", interface.namespace, interface.name, method);
        if methods.len() >= 256 && !methods.contains_key(&key) {
            return;
        }
        let totals = methods.entry(key.clone()).or_default();
        totals.calls += 1;
        totals.micros += self.started.elapsed().as_micros();
        totals.visits += visits;
        if totals.calls.is_power_of_two() {
            tracing::info!(
                target: "magumu_perf",
                method = key,
                calls = totals.calls,
                micros = totals.micros as u64,
                visits = totals.visits,
                "output_checks"
            );
        }
    }
}
