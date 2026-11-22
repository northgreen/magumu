//! 候选的附属目录与服务发现共享发布边界；读取标记不授予服务调用能力
use crate::BindingId;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Clone)]
pub struct Publication(Arc<State>);
struct State {
    visible: AtomicBool,
    effects: AtomicBool,
    replaces: Vec<BindingId>,
}
impl Publication {
    pub(crate) fn staged(replaces: Vec<BindingId>) -> Self {
        Self(Arc::new(State {
            visible: AtomicBool::new(false),
            effects: AtomicBool::new(false),
            replaces,
        }))
    }
    /// 普通目录只在发现批次成功后采用候选注册。
    pub fn is_visible(&self) -> bool {
        self.0.visible.load(Ordering::Acquire)
    }
    /// 只允许覆盖本次批次冻结的旧提供者，不能借候选身份抢占其他模块。
    pub fn replaces(&self, owner: BindingId) -> bool {
        self.0.replaces.contains(&owner)
    }
    /// 附属初始化已修改共享状态时，失败不能伪报成完整回滚。
    pub fn record_shared_effect(&self) {
        if !self.is_visible() {
            self.0.effects.store(true, Ordering::Release);
        }
    }
    pub fn has_shared_effects(&self) -> bool {
        self.0.effects.load(Ordering::Acquire)
    }
    pub(crate) fn publish(&self) {
        self.0.visible.store(true, Ordering::Release);
    }
}
