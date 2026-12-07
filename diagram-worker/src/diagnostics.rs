//! 上游部分解析器以WARN报告跳过语句；宿主把这种部分成功视为失败，不能静默漏图
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tracing::{
    Event, Metadata, Subscriber,
    span::{Attributes, Id, Record},
};
struct WarningProbe(Arc<AtomicBool>);
impl Subscriber for WarningProbe {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        *metadata.level() <= tracing::Level::WARN
    }
    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, _: &Event<'_>) {
        self.0.store(true, Ordering::Release);
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}
pub(super) fn render(source: &str) -> Result<String, super::Failure> {
    let warned = Arc::new(AtomicBool::new(false));
    figurehead::plugins::flowchart::clear_warnings();
    let result =
        tracing::subscriber::with_default(WarningProbe(warned.clone()), || {
            super::flowchart::render(source).unwrap_or_else(|| {
                figurehead::render(source)
                    .map_err(|_| super::Failure::InvalidSource)
            })
        });
    let skipped = !figurehead::plugins::flowchart::take_warnings().is_empty();
    if skipped || warned.load(Ordering::Acquire) {
        return Err(super::Failure::InvalidSource);
    }
    result
}
