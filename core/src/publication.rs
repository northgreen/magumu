//! 候选的附属目录与服务发现共享发布边界；读取标记不授予服务调用能力
use crate::BindingId;
mod local;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// 多个候选附属目录共用的发布屏障；仅成功cutover才能打开
#[derive(Clone)]
pub struct Publication(Arc<State>);
/// 附属状态的稳定提交身份；同一批次必须合并同一资源的全部编辑。
#[derive(Clone, Default)]
pub struct PublicationResource(Arc<()>);
struct State {
    visible: AtomicBool,
    effects: AtomicBool,
    replaces: Vec<BindingId>,
    local: std::sync::Mutex<Option<std::thread::ThreadId>>,
    owners: std::sync::Mutex<Vec<BindingId>>,
}
impl Publication {
    pub(crate) fn staged(replaces: Vec<BindingId>) -> Self {
        Self(Arc::new(State {
            visible: AtomicBool::new(false),
            effects: AtomicBool::new(false),
            replaces,
            local: std::sync::Mutex::new(None),
            owners: std::sync::Mutex::new(Vec::new()),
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
    /// 候选准备是否记录过无法宣称完全回滚的共享状态副作用
    pub fn has_shared_effects(&self) -> bool {
        self.0.effects.load(Ordering::Acquire)
    }
    /// 两个附属资源是否属于同一个提交批次。
    pub fn same_batch(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    /// 附属资源创建者也必须在提交时保持原Active代次，不能只校验服务导出者。
    pub fn require_live_owner(&self, owner: BindingId) {
        if self.is_visible() {
            return;
        }
        let mut owners = self.0.owners.lock().expect("附属owner锁");
        if !owners.contains(&owner) {
            owners.push(owner);
        }
    }
    pub(crate) fn required_owners(&self) -> Vec<BindingId> {
        self.0.owners.lock().expect("附属owner锁").clone()
    }
    /// 注册可信LocalSet状态参与者，不执行future或跨线程传递本地状态。
    /// check必须只读；apply必须无失败且不调用用户代码。所有check通过后，
    /// 内核在同一同步提交段执行apply，随后同时公开发现及附属目录。
    pub fn stage_local(
        &self,
        resource: &PublicationResource,
        check: impl Fn() -> crate::Result<()> + 'static,
        apply: impl FnOnce() + 'static,
    ) -> crate::Result<()> {
        self.local_stage(resource.clone(), Box::new(check), Box::new(apply))
    }
    pub(crate) fn publish(&self) {
        self.local_apply();
        self.0.visible.store(true, Ordering::Release);
    }
}
