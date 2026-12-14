//! 按来源身份加载的 TUI 历史页。
//!
//! UI 调用 request，调度返回的 Job，再把结果交给 complete。
//! Pending 期间可继续绘制旧帧；SourceSlice 只借用当前缓存页。
//! 本部件复用原应用的受管历史客户端，生命周期由窗口所有者管理。
mod accounting;
mod admission;
mod cache;
mod jobs;
mod navigation;
mod provider;
mod requests;
mod source;
mod storage;
mod types;

pub use jobs::{Completion, Job};
pub use provider::Provider;
pub use requests::{BodyPosition, Request};
pub(crate) use source::{HistoryLine, HistoryLinePart};
pub use source::{SourceAnchor, SourceSlice};
pub use types::{Area, Completed, Error, Limits, PageId, RequestState, Usage};

use magumu_session_api::history::FrozenView;
use storage::{Flights, Store};

/// 一个窗口所持有的历史目录、正文页和在途预留。
///
/// 页面和在途载荷分别纳入 metadata_bytes、body_bytes。
/// 可见页由 set_visible 固定，其余页按最近使用顺序逐出。
/// 关闭前由所有者取消已调度的 future，再调用 retire 释放引用。
pub struct HistoryPages {
    limits: Limits,
    binding: u64,
    generation: u64,
    sequence: u64,
    view: Option<FrozenView>,
    base_bytes: usize,
    metadata: Store<cache::Metadata>,
    bodies: Store<cache::BodyChunk>,
    flights: Flights,
}

impl HistoryPages {
    /// 使用显式容量及原应用签发的冻结视图建立窗口缓存。
    pub fn new(
        limits: Limits,
        binding: u64,
        view: FrozenView,
    ) -> Result<Self, Error> {
        limits.check()?;
        let base_bytes = std::mem::size_of::<Self>()
            .saturating_add(accounting::view_heap(&view));
        if base_bytes > limits.metadata_bytes {
            return Err(Error::BudgetExceeded {
                area: Area::Metadata,
                required: base_bytes,
                limit: limits.metadata_bytes,
            });
        }
        Ok(Self {
            limits,
            binding,
            generation: 1,
            sequence: 0,
            view: Some(view),
            base_bytes,
            metadata: Store::default(),
            bodies: Store::default(),
            flights: Flights::default(),
        })
    }

    /// 切换来源视图，释放旧页并使全部旧 Job 失效。
    pub fn rebind(
        &mut self,
        binding: u64,
        view: FrozenView,
    ) -> Result<(), Error> {
        let generation = self
            .generation
            .checked_add(1)
            .ok_or(Error::GenerationExhausted)?;
        let mut replacement = Self::new(self.limits, binding, view)?;
        replacement.generation = generation;
        *self = replacement;
        Ok(())
    }

    /// 取消或关闭窗口时释放视图、目录、正文和在途登记。
    ///
    /// 所有者负责丢弃已调度 future；迟到 Completion 仍可安全提交。
    pub fn retire(&mut self) {
        self.view = None;
        self.generation = self.generation.saturating_add(1);
        self.base_bytes = 0;
        self.metadata = Store::default();
        self.bodies = Store::default();
        self.flights = Flights::default();
    }

    /// 返回当前窗口绑定和代次，供控制器关联等待状态。
    pub fn identity(&self) -> (u64, u64) {
        (self.binding, self.generation)
    }

    /// 返回当前固定历史视图，控制器据此在实时授权后续读原水位。
    pub(crate) fn frozen_view(&self) -> Result<FrozenView, Error> {
        self.view().cloned()
    }

    /// 返回实际缓存容量与在途预留的合计。
    pub fn usage(&self) -> Usage {
        Usage {
            metadata_bytes: self.base_bytes
                + self.metadata.bytes()
                + self.flights.bytes(Area::Metadata),
            body_bytes: self.bodies.bytes() + self.flights.bytes(Area::Body),
            inflight: self.flights.len(),
            metadata_pages: self.metadata.len(),
            body_pages: self.bodies.len(),
        }
    }

    fn view(&self) -> Result<&FrozenView, Error> {
        self.view.as_ref().ok_or(Error::Retired)
    }

    fn next_id(&mut self) -> Result<PageId, Error> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or(Error::GenerationExhausted)?;
        Ok(PageId {
            generation: self.generation,
            sequence: self.sequence,
        })
    }
}

#[cfg(test)]
mod job_tests;
#[cfg(test)]
mod property_tests;
#[cfg(test)]
mod tests;
