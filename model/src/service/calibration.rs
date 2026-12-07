//! 连接代次共享校准；各工作域提交一次完成样本并读取同一计数权威。
pub(super) use crate::calculation::{Calibration, Sample};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

type SharedCalibration = Arc<Mutex<Calibration>>;
/// 同一连接代次的模型校准权威，供固定工作域工厂共享。
///
/// 每个模型身份拥有一个有界校准状态；此对象仅在内存传递，随连接池释放。
#[derive(Clone, Default)]
pub struct CalibrationStore(Arc<Mutex<BTreeMap<String, SharedCalibration>>>);
impl CalibrationStore {
    pub(super) fn model(&self, identity: &str) -> SharedCalibration {
        self.0
            .lock()
            .expect("模型校准目录锁")
            .entry(identity.into())
            .or_default()
            .clone()
    }
}

impl Sample {
    pub(crate) fn event(&mut self, event: &crate::projection::StreamEvent) {
        use crate::projection::StreamEvent;
        match event {
            StreamEvent::UsageDetails(usage) => self.usage(usage.input),
            StreamEvent::Finished => self.finished(),
            StreamEvent::End(finish) => self.finish(finish.error().is_none()),
            _ => {}
        }
    }
}
