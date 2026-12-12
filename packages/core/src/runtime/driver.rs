//! 生命周期状态的单写者：接收命令与异步完成事实，再推进可运行实例
//!
//! 用户步骤和逆操作在独立任务执行，本循环不能等待它们，否则取消与依赖退役会互锁。
//! 完成事实必须先记账再回复调用者；接收方消失不代表已产生的副作用可以遗忘
use super::{
    Runtime,
    protocol::{self, Command, Event, Reply},
    state::State,
};
use crate::{
    BindingId, Error, FiberId, FiberState, Result, Snapshot, Undo,
    effect::Receipt, module::Activation,
};
use std::collections::BTreeMap;
use tokio::sync::mpsc;

#[cfg(test)]
#[path = "driver_tests.rs"]
mod tests;

pub(super) struct Driver {
    pub state: State,
    pub runtime: Runtime,
    pub events: mpsc::UnboundedSender<Event>,
    pub continuations: BTreeMap<FiberId, Box<dyn Activation>>,
    pub waiters: Vec<Reply<Snapshot>>,
    pub shutdown: Vec<Reply<Snapshot>>,
    pub next_effect: u64,
    discovery: (u64, Vec<ProviderStamp>),
    lifecycle: BTreeMap<FiberId, LifecycleStamp>,
    metrics: Option<Metrics>,
}
#[derive(Default)]
struct Metrics {
    inputs: u64,
    pumps: u64,
    scanned: u64,
    lifecycle: u64,
    discovery: u64,
}
#[derive(PartialEq)]
struct ProviderStamp {
    id: FiberId,
    epoch: u64,
    state: FiberState,
    retired: bool,
    failed_effect: Option<String>,
}
#[derive(PartialEq)]
struct LifecycleStamp {
    provider: ProviderStamp,
    calls: usize,
    receipts: usize,
    busy: bool,
}
/// 调用只改变原owner的计数；服务/树变化仍进入完整固定点。
enum Work {
    Read,
    Owner(FiberId),
    Graph,
}
impl Work {
    fn command(command: &Command) -> Self {
        match command {
            Command::DiscoveryRevision(_)
            | Command::Providers(..)
            | Command::Provider(..)
            | Command::Snapshot(_)
            | Command::ServiceOwner(..)
            | Command::OptionalServiceOwner(..) => Self::Read,
            Command::Pin(who, ..)
            | Command::Unpin(who)
            | Command::Call { who, .. } => Self::Owner(who.fiber),
            _ => Self::Graph,
        }
    }
    fn event(event: &Event) -> Self {
        match event {
            Event::Call(who, ..) => Self::Owner(who.fiber),
            _ => Self::Graph,
        }
    }
}
impl Driver {
    pub fn start(
        runtime: Runtime,
        mut commands: mpsc::UnboundedReceiver<Command>,
    ) {
        let (events, mut inbox) = mpsc::unbounded_channel();
        let mut driver = Self {
            state: State::default(),
            runtime,
            events,
            continuations: BTreeMap::new(),
            waiters: Vec::new(),
            shutdown: Vec::new(),
            next_effect: 0,
            discovery: (0, Vec::new()),
            lifecycle: BTreeMap::new(),
            metrics: std::env::var_os("MAGUMU_PERF")
                .map(|_| Metrics::default()),
        };
        let executor = driver.runtime.clone();
        executor.spawn(async move {
            loop {
                let work = tokio::select! {
                    Some(command) = commands.recv() => {
                        let work = Work::command(&command);
                        driver = driver.dispatch(command).await;
                        work
                    },
                    Some(event) = inbox.recv() => {
                        let work = Work::event(&event);
                        driver.event(event);
                        work
                    },
                    else => break,
                };
                // 纯查询只读单写者已推进的状态；状态变更与完成事件已负责泵。
                // 查询后的额外全图扫描无法产生新事实，反而拖慢短调用链。
                driver.drive(work);
                driver.flush_waiters();
                driver.report_metrics();
                if driver.state.closing && driver.state.fibers.is_empty() {
                    break;
                }
            }
            // Runtime句柄可继续存活；关闭也必须唤醒等待者去读取RuntimeClosed。
            driver.runtime.lifecycle.send_modify(|revision| {
                *revision = revision.wrapping_add(1);
            });
        });
    }
    fn drive(&mut self, work: Work) {
        match work {
            Work::Read => return,
            Work::Owner(id)
                if self.state.fibers.get(&id).is_some_and(|f| {
                    f.state == FiberState::Active
                        && !f.retired
                        && f.error.is_none()
                }) =>
            {
                // Active且无图变化时，计数/回执既不能改变target，也不能解锁清理。
                // Loading/Unloading、panic、退役及服务变更一律走完整固定点。
                self.publish_owner(id);
                return;
            }
            _ => {}
        }
        self.pump();
        self.publish_discovery();
        self.publish_lifecycle();
    }
    fn stamp(&self, id: FiberId) -> LifecycleStamp {
        let fiber = &self.state.fibers[&id];
        LifecycleStamp {
            provider: ProviderStamp {
                id,
                epoch: fiber.epoch,
                state: fiber.state,
                retired: fiber.retired,
                failed_effect: fiber.failed_effect.clone(),
            },
            calls: fiber.calls,
            receipts: fiber.receipts.len(),
            busy: fiber.busy,
        }
    }
    fn publish_owner(&mut self, id: FiberId) {
        if let Some(metrics) = &mut self.metrics {
            metrics.lifecycle += 1;
        }
        let stamp = self.stamp(id);
        if self.lifecycle.get(&id) != Some(&stamp) {
            self.lifecycle.insert(id, stamp);
            self.runtime.lifecycle.send_modify(|revision| {
                *revision = revision.wrapping_add(1);
            });
        }
    }
    fn publish_lifecycle(&mut self) {
        if let Some(metrics) = &mut self.metrics {
            metrics.lifecycle += self.state.fibers.len() as u64;
        }
        let current = self
            .state
            .fibers
            .keys()
            .map(|id| (*id, self.stamp(*id)))
            .collect();
        if current != self.lifecycle {
            self.lifecycle = current;
            self.runtime.lifecycle.send_modify(|revision| {
                *revision = revision.wrapping_add(1);
            });
        }
    }
    fn publish_discovery(&mut self) {
        if let Some(metrics) = &mut self.metrics {
            metrics.discovery += self.state.fibers.len() as u64;
        }
        let providers = self
            .state
            .fibers
            .iter()
            .filter(|(_, fiber)| !fiber.component.spec.provide.is_empty())
            .map(|(id, fiber)| ProviderStamp {
                id: *id,
                epoch: fiber.epoch,
                state: fiber.state,
                retired: fiber.retired,
                failed_effect: fiber.failed_effect.clone(),
            })
            .collect();
        let current = (self.state.revision, providers);
        if current != self.discovery {
            self.discovery = current;
            self.runtime.changes.send_modify(|revision| {
                *revision = revision.wrapping_add(1);
            });
        }
    }
    pub fn receipt(&mut self, id: FiberId, label: String, undo: Undo) {
        if undo.is_noop() {
            return;
        }
        self.next_effect += 1;
        self.state
            .fibers
            .get_mut(&id)
            .expect("live owner")
            .receipts
            .push(Receipt {
                id: self.next_effect,
                label,
                undo,
            });
    }
    fn event(&mut self, event: Event) {
        match event {
            Event::Step(who, result) => self.step_done(who, result),
            Event::Call(who, label, result, reply) => {
                self.state
                    .fibers
                    .get_mut(&who.fiber)
                    .expect("in-flight owner")
                    .calls -= 1;
                let operations = &mut self
                    .state
                    .fibers
                    .get_mut(&who.fiber)
                    .expect("in-flight owner")
                    .operations;
                if let Some(index) =
                    operations.iter().position(|name| name == &label)
                {
                    operations.remove(index);
                }
                if let Err(Error::TaskPanicked(message)) = &result {
                    self.state
                        .fibers
                        .get_mut(&who.fiber)
                        .expect("in-flight owner")
                        .error = Some(Error::TaskPanicked(message.clone()));
                }
                // 先接管回执，再交付结果；即使reply已被丢弃仍负责最终清理
                let result = result.map(|effect| {
                    self.receipt(who.fiber, label, effect.undo);
                    effect.value
                });
                let _ = reply.send(result);
            }
            Event::Undo(who, label, result) => {
                let f =
                    self.state.fibers.get_mut(&who.fiber).expect("undo owner");
                f.busy = false;
                f.current = None;
                if let Err(error) = result {
                    f.failed_effect = Some(label);
                    f.error = Some(error);
                    // FnOnce清理失败不能盲目重试；保留依赖和代码，阻止不安全卸载
                    f.state = FiberState::Faulted;
                }
            }
        }
    }
    fn step_done(
        &mut self,
        who: BindingId,
        result: Result<(Box<dyn Activation>, crate::Step)>,
    ) {
        let f = self.state.fibers.get_mut(&who.fiber).expect("step owner");
        f.busy = false;
        f.current = None;
        match result {
            Ok((activation, step)) => {
                let (done, undo) = step.split();
                self.receipt(who.fiber, "activation step".into(), undo);
                let f =
                    self.state.fibers.get_mut(&who.fiber).expect("step owner");
                if !f.target_matches_committed() {
                    f.state = FiberState::Unloading;
                } else if done && f.calls == 0 {
                    f.state = FiberState::Active;
                } else {
                    f.finished = done;
                    self.continuations.insert(who.fiber, activation);
                }
            }
            Err(error) => {
                if error != Error::TargetChanged {
                    f.error = Some(error);
                }
                f.state = FiberState::Unloading;
            }
        }
    }
    fn flush_waiters(&mut self) {
        // 无观察者时无需为每次收键/内容调用克隆整份运行时快照。
        if self.waiters.is_empty() && self.shutdown.is_empty() {
            return;
        }
        // Faulted可能无限钉住Unloading提供者，立即交出等待图以免settle掩盖故障
        let fault = self
            .state
            .fibers
            .values()
            .any(|f| f.state == FiberState::Faulted);
        if !fault && !self.state.quiet() {
            return;
        }
        let snapshot = self.state.snapshot();
        for waiter in self.waiters.drain(..) {
            let _ = waiter.send(if fault {
                Err(Error::Faulted(snapshot.clone()))
            } else {
                Ok(snapshot.clone())
            });
        }
        if fault {
            for waiter in self.shutdown.drain(..) {
                let _ = waiter.send(Err(Error::Faulted(snapshot.clone())));
            }
        } else if self.state.closing {
            self.state.fibers.clear();
            self.state.reservations.clear();
            for waiter in self.shutdown.drain(..) {
                let _ = waiter.send(Ok(snapshot.clone()));
            }
        }
    }
    fn pump(&mut self) {
        if let Some(metrics) = &mut self.metrics {
            metrics.pumps += 1;
        }
        loop {
            let ids = self.state.fibers.keys().copied().collect::<Vec<_>>();
            if let Some(metrics) = &mut self.metrics {
                metrics.scanned += ids.len() as u64;
            }
            let mut changed = false;
            for id in &ids {
                if !self.state.target_is_current(*id) {
                    let target = self.state.target(*id);
                    self.state.fibers.get_mut(id).expect("registered").target =
                        target;
                }
                let f = self.state.fibers.get_mut(id).expect("registered");
                if f.state == FiberState::Active
                    && !f.target_matches_committed()
                {
                    f.state = FiberState::Unloading;
                    changed = true;
                }
            }
            if changed {
                continue;
            }
            for id in ids {
                changed |= self.advance(id);
            }
            changed |= self.collect_discarded();
            if !changed {
                break;
            }
        }
    }
    fn report_metrics(&mut self) {
        let Some(metrics) = &mut self.metrics else {
            return;
        };
        metrics.inputs += 1;
        if metrics.inputs % 1024 == 0 {
            tracing::info!(
                target: "magumu_perf",
                inputs = metrics.inputs,
                pumps = metrics.pumps,
                scanned = metrics.scanned,
                lifecycle_nodes = metrics.lifecycle,
                discovery_nodes = metrics.discovery,
                "core_work"
            );
        }
    }
    fn advance(&mut self, id: FiberId) -> bool {
        let Some(f) = self.state.fibers.get(&id) else {
            return false;
        };
        if f.busy || f.calls != 0 {
            return false;
        }
        match f.state {
            FiberState::Inactive if f.target.is_some() => {
                if !self.reap_children(id) {
                    return false;
                }
                self.begin(id);
                true
            }
            FiberState::Loading => {
                if f.finished && f.target_matches_committed() {
                    self.state.fibers.get_mut(&id).expect("registered").state =
                        FiberState::Active;
                    self.continuations.remove(&id);
                } else {
                    self.next(id);
                }
                true
            }
            FiberState::Unloading if self.state.relied(id).is_empty() => {
                self.unload(id);
                true
            }
            _ => false,
        }
    }
    fn begin(&mut self, id: FiberId) {
        let committed = self.state.resolve(id).expect("satisfied target");
        let f = self.state.fibers.get_mut(&id).expect("registered");
        f.epoch += 1;
        f.finished = false;
        f.committed = committed;
        f.state = FiberState::Loading;
        self.next(id);
    }
    // 旧子节点属于上一代激活；先释放其预留，工厂才能用相同服务键重建新一代
    fn reap_children(&mut self, id: FiberId) -> bool {
        let children = self
            .state
            .fibers
            .iter()
            .filter_map(|(child, f)| (f.parent == Some(id)).then_some(*child))
            .collect::<Vec<_>>();
        for child in children {
            let f = &self.state.fibers[&child];
            if !f.retired
                || !matches!(f.state, FiberState::Inactive | FiberState::Failed)
                || f.busy
                || f.calls != 0
            {
                return false;
            }
            if !self.reap_children(child) {
                return false;
            }
            self.state.fibers.remove(&child);
            self.state.reservations.retain(|_, owner| *owner != child);
        }
        true
    }
    fn next(&mut self, id: FiberId) {
        let f = self.state.fibers.get_mut(&id).expect("registered");
        if !f.target_matches_committed() {
            f.state = FiberState::Unloading;
            self.continuations.remove(&id);
            return;
        }
        f.busy = true;
        f.current = Some("activation step".into());
        let who = f.identity(id);
        let ctx = protocol::context(&self.runtime, who, f.view.clone(), false);
        let factory = f.component.factory.clone();
        let activation = self.continuations.remove(&id);
        let task = self.runtime.spawn(async move {
            let mut activation = activation.unwrap_or_else(|| factory());
            let step = activation.next(ctx).await?;
            Ok((activation, step))
        });
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = task.await.unwrap_or_else(|error| {
                Err(Error::TaskPanicked(error.to_string()))
            });
            let _ = events.send(Event::Step(who, result));
        });
    }
    fn unload(&mut self, id: FiberId) {
        let f = self.state.fibers.get_mut(&id).expect("registered");
        let Some(receipt) = f.receipts.pop() else {
            f.committed.clear();
            f.bindings.clear();
            f.state = if f.error.is_some() {
                FiberState::Failed
            } else {
                FiberState::Inactive
            };
            self.continuations.remove(&id);
            return;
        };
        let label = format!("{}: {}", receipt.id, receipt.label);
        f.busy = true;
        f.current = Some(label.clone());
        let who = f.identity(id);
        let ctx = protocol::context(&self.runtime, who, f.view.clone(), true);
        let task = self
            .runtime
            .spawn(async move { receipt.undo.run(ctx).await });
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = task.await.unwrap_or_else(|error| {
                Err(Error::TaskPanicked(error.to_string()))
            });
            let _ = events.send(Event::Undo(who, label, result));
        });
    }
}
