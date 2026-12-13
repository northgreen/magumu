use super::accounting::reservation;
use super::cache::Page;
use super::storage::{Flight, Store};
use super::{
    Area, Completed, Completion, Error, HistoryPages, Job, PageId, Request,
    RequestState,
};
use magumu_session_api::history::PageBudget;

impl HistoryPages {
    /// 命中已有页或登记一次有界读取；visible 固定本页及其预留。
    ///
    /// Pending 中只有 Some(Job) 需要执行，重复请求沿用原等待票据。
    /// PageBudget 限制新的服务端读取，命中时复用已缓存的完整页面。
    pub fn request(
        &mut self,
        request: Request,
        budget: PageBudget,
        visible: bool,
    ) -> Result<RequestState, Error> {
        request.check(self.view()?)?;
        let reserve = reservation(self.view()?, &request, budget)?;
        let key = request.key();
        let hit = match key.area() {
            Area::Metadata => self.metadata.find(key, visible),
            Area::Body => self.bodies.find(key, visible),
        };
        if let Some(id) = hit {
            return Ok(RequestState::Ready(id));
        }
        if let Some(id) = self.flights.find(key, visible) {
            return Ok(RequestState::Pending { id, job: None });
        }
        if self.flights.len() >= self.limits.max_inflight {
            return Err(Error::InflightLimit);
        }
        let id = self.next_id()?;
        self.make_room(key.area(), reserve)?;
        let job = Job {
            id,
            binding: self.binding,
            view: self.view()?.clone(),
            request,
            budget,
        };
        self.flights.insert(Flight {
            id,
            key,
            pinned: visible,
            reserve,
            next: None,
        });
        Ok(RequestState::Pending {
            id,
            job: Some(Box::new(job)),
        })
    }

    /// 消费读取结果；陈旧结果立即释放，失败释放对应在途预留。
    pub fn complete(
        &mut self,
        completion: Completion,
    ) -> Result<Completed, Error> {
        if self.view.is_none()
            || completion.binding != self.binding
            || completion.id.generation != self.generation
        {
            return Ok(Completed::Stale);
        }
        let Some(flight) = self.flights.take(completion.id) else {
            return Ok(Completed::Stale);
        };
        match completion.page? {
            Page::Metadata(page) => {
                self.make_room(Area::Metadata, Store::charge(&page))?;
                self.metadata.insert(
                    flight.id,
                    flight.key,
                    page,
                    flight.pinned,
                );
            }
            Page::Body(page) => {
                self.make_room(Area::Body, Store::charge(&page))?;
                self.bodies
                    .insert(flight.id, flight.key, page, flight.pinned);
            }
        }
        Ok(Completed::Ready(flight.id))
    }

    /// 原子替换可见集合；可同时包含已缓存页和等待票据。
    ///
    /// 旧帧仍在展示时，应把其页面与待展示页面一同列入。
    pub fn set_visible(&mut self, ids: &[PageId]) -> Result<(), Error> {
        self.view()?;
        if ids.iter().any(|id| {
            self.metadata.get(*id).is_none()
                && self.bodies.get(*id).is_none()
                && !self.flights.contains(*id)
        }) {
            return Err(Error::MissingPage);
        }
        self.metadata.set_visible(ids);
        self.bodies.set_visible(ids);
        self.flights.set_visible(ids);
        Ok(())
    }

    /// 所有者取消对应 future 后解除预留，后续迟到结果按 Stale 处理。
    pub fn cancel(&mut self, id: PageId) -> bool {
        self.flights.take(id).is_some()
    }

    fn make_room(&mut self, area: Area, amount: usize) -> Result<(), Error> {
        let limit = self.limits.bytes(area);
        if amount > limit {
            return Err(Error::BudgetExceeded {
                area,
                required: amount,
                limit,
            });
        }
        let fixed = match area {
            Area::Metadata => self.base_bytes + self.metadata.pinned_bytes(),
            Area::Body => self.bodies.pinned_bytes(),
        };
        let protected = fixed
            .saturating_add(self.flights.bytes(area))
            .saturating_add(amount);
        if protected > limit {
            return Err(Error::PinnedLimit {
                area,
                required: protected,
                limit,
            });
        }
        while self.area_bytes(area).saturating_add(amount) > limit {
            let removed = match area {
                Area::Metadata => self.metadata.evict_oldest(),
                Area::Body => self.bodies.evict_oldest(),
            };
            debug_assert!(removed, "可逐出容量已在准入时核对");
            if !removed {
                return Err(Error::BudgetExceeded {
                    area,
                    required: self.area_bytes(area) + amount,
                    limit,
                });
            }
        }
        Ok(())
    }

    fn area_bytes(&self, area: Area) -> usize {
        let usage = self.usage();
        match area {
            Area::Metadata => usage.metadata_bytes,
            Area::Body => usage.body_bytes,
        }
    }
}
