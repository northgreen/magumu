//! 协调器命令处理：同步校验身份和声明，再将用户工作交给独立任务
//!
//! 此处不能await用户逻辑；插入和提供成功后立即登记逆操作，取消回复不撤销责任
use super::{
    driver::Driver,
    protocol::{Command, Event, Reply},
};
use crate::{
    BindingId, Component, Error, FiberId, FiberState, Result, Undo, View,
    coeffect::{Policy, Slot, Value},
    fiber::Fiber,
};

impl Driver {
    pub(super) fn command(&mut self, command: Command) {
        match command {
            Command::Providers(keys, view, reply) => {
                let providers = keys
                    .into_iter()
                    .map(|key| self.discovered(Slot(key.0, view.realm(key.0))))
                    .collect();
                let _ = reply.send(Ok(providers));
            }
            Command::DiscoveryRevision(reply) => {
                let _ = reply.send(Ok(self.state.revision));
            }
            Command::Cutover(revision, changes, reply) => {
                let result = self.cutover(revision, changes);
                let _ = reply.send(result);
            }
            Command::Insert {
                component,
                parent,
                view,
                reply,
            } => {
                let changes_discovery = !component.spec.provide.is_empty();
                let result = self.insert(component, parent, view);
                if result.is_ok() && changes_discovery {
                    self.state.revision += 1;
                }
                let _ = reply.send(result);
            }
            Command::Retire(id, reply) => {
                let changes_discovery = self.state.contains_exports(id);
                let result = self
                    .state
                    .fibers
                    .get_mut(&id)
                    .ok_or(Error::UnknownFiber(id))
                    .map(|f| f.retired = true);
                if result.is_ok() && changes_discovery {
                    self.state.revision += 1;
                }
                let _ = reply.send(result);
            }
            Command::RetireChild(who, id, cleanup, reply) => {
                let result = self
                    .state
                    .check(who, cleanup)
                    .and_then(|_| {
                        self.state
                            .fibers
                            .get(&id)
                            .ok_or(Error::UnknownFiber(id))
                    })
                    .and_then(|f| {
                        if f.parent == Some(who.fiber) {
                            Ok(())
                        } else {
                            Err(Error::StaleActivation)
                        }
                    });
                if result.is_ok() {
                    self.state.fibers.get_mut(&id).unwrap().retired = true;
                    if self.state.contains_exports(id) {
                        self.state.revision += 1;
                    }
                }
                let _ = reply.send(result);
            }
            Command::Discard(id) => {
                if self.state.contains_exports(id) {
                    self.state.revision += 1;
                }
                let mut pending = vec![id];
                while let Some(id) = pending.pop() {
                    pending.extend(self.state.fibers.iter().filter_map(
                        |(child, fiber)| {
                            (fiber.parent == Some(id)).then_some(*child)
                        },
                    ));
                    if let Some(fiber) = self.state.fibers.get_mut(&id) {
                        fiber.retired = true;
                        fiber.discard_when_inactive = true;
                    }
                }
            }
            Command::Provider(key, view, reply) => {
                let slot = Slot(key, view.realm(key));
                let provider =
                    self.state.reservations.get(&slot).and_then(|id| {
                        self.state
                            .fibers
                            .get(id)
                            .filter(|fiber| {
                                !fiber.retired
                                    && fiber.state == FiberState::Active
                                    && fiber.bindings.contains_key(&Slot(
                                        key,
                                        fiber.view.realm(key),
                                    ))
                            })
                            .map(|fiber| fiber.identity(*id))
                    });
                let _ = reply.send(Ok(provider));
            }
            Command::Remove(id, reply) => {
                let result = self.remove(id);
                let _ = reply.send(result);
            }
            Command::Snapshot(reply) => {
                let _ = reply.send(Ok(self.state.snapshot()));
            }
            Command::Settle(reply) => self.waiters.push(reply),
            Command::ServiceOwner(who, key, cleanup, reply) => {
                let result = self
                    .state
                    .check(who, cleanup)
                    .and_then(|_| self.state.service_owner(who, key))
                    .map(|who| crate::ActivationOwner {
                        runtime: self.runtime.clone(),
                        who,
                    });
                let _ = reply.send(result);
            }
            Command::OptionalServiceOwner(who, key, cleanup, reply) => {
                let result = self
                    .state
                    .check(who, cleanup)
                    .and_then(|_| self.state.optional_service_owner(who, key))
                    .map(|owner| {
                        owner.map(|who| crate::ActivationOwner {
                            runtime: self.runtime.clone(),
                            who,
                        })
                    });
                let _ = reply.send(result);
            }
            Command::Pin(who, live, reply) => {
                let result = if live {
                    self.state.check(who, false)
                } else {
                    self.state.fiber(who).and_then(|f| {
                        if matches!(
                            f.state,
                            FiberState::Loading | FiberState::Active
                        ) || (f.state == FiberState::Unloading && !f.busy)
                        {
                            Ok(())
                        } else {
                            Err(Error::StaleActivation)
                        }
                    })
                };
                if result.is_ok() {
                    let f = self
                        .state
                        .fibers
                        .get_mut(&who.fiber)
                        .expect("validated owner");
                    f.calls += 1;
                    f.operations.push("exported callable".into());
                }
                let result = result.map(|()| crate::CallLease {
                    runtime: self.runtime.clone(),
                    who,
                });
                // 租约由回复拥有，接收方消失也会Drop并排队Unpin，避免取消泄漏计数
                let _ = reply.send(result);
            }
            Command::Unpin(who) => self.unpin(who),
            Command::Shutdown(reply) => {
                self.state.closing = true;
                for f in self.state.fibers.values_mut() {
                    f.retired = true;
                }
                self.shutdown.push(reply);
            }
            Command::Provide(who, key, value, reply) => {
                let result = self.provide(who, key, value);
                let _ = reply.send(result);
            }
            Command::Withdraw(who, key, reply) => {
                let result =
                    self.state.fiber(who).map(|f| Slot(key, f.view.realm(key)));
                let result = result.map(|slot| {
                    self.state
                        .fibers
                        .get_mut(&who.fiber)
                        .expect("live owner")
                        .bindings
                        .remove(&slot);
                });
                let _ = reply.send(result);
            }
            Command::Call {
                who,
                key,
                invoke,
                cleanup,
                label,
                reply,
            } => {
                let resolved = self.state.check(who, cleanup).and_then(|()| {
                    key.map(|k| self.state.lookup(who, k)).unwrap_or_else(
                        || Ok((std::sync::Arc::new(()) as Value, None)),
                    )
                });
                match resolved {
                    Ok((value, policy)) => {
                        self.invoke(who, label, value, policy, invoke, reply)
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
            }
        }
    }
    fn unpin(&mut self, who: BindingId) {
        let f = self.state.fibers.get_mut(&who.fiber).expect("pinned owner");
        f.calls -= 1;
        let index = f
            .operations
            .iter()
            .position(|s| s == "exported callable")
            .expect("pin label");
        f.operations.remove(index);
    }
    fn insert(
        &mut self,
        mut component: Component,
        parent: Option<BindingId>,
        view: View,
    ) -> Result<FiberId> {
        if self.state.closing {
            return Err(Error::RuntimeClosed);
        }
        if let Some(who) = parent {
            self.state.check(who, false)?;
            // 将继承能力落实为子节点显式依赖，使子清理独立钉住原提供者，
            // 不能仅靠父节点的依赖边推断子资源已经排空
            let inherited =
                self.state.fiber(who)?.component.spec.inject.clone();
            let inherited_optional =
                self.state.fiber(who)?.component.spec.optional.clone();
            for (key, metadata) in inherited {
                if !component.spec.provide.contains(&key) {
                    if inherited_optional.contains(&key) {
                        if !component.spec.inject.contains_key(&key) {
                            component.spec.optional.insert(key);
                        }
                    } else {
                        component.spec.optional.remove(&key);
                    }
                    component.spec.inject.entry(key).or_insert(metadata);
                }
            }
        }
        self.validate_interfaces(&component, &view)?;
        for key in &component.spec.provide {
            let slot = Slot(*key, view.realm(*key));
            if self.state.reservations.contains_key(&slot) {
                return Err(Error::ProviderConflict(key.name));
            }
        }
        let id = FiberId::fresh();
        for key in &component.spec.provide {
            self.state
                .reservations
                .insert(Slot(*key, view.realm(*key)), id);
        }
        self.state
            .fibers
            .insert(id, Fiber::new(component, parent.map(|p| p.fiber), view));
        if let Some(parent) = parent {
            let runtime = self.runtime.clone();
            self.receipt(
                parent.fiber,
                "child retirement".into(),
                Undo::new(move |_| async move {
                    match runtime.retire(id).await {
                        Err(Error::UnknownFiber(_)) => Ok(()),
                        result => result,
                    }
                }),
            );
            self.state.fibers.get_mut(&id).unwrap().parent_receipt =
                Some(self.next_effect);
        }
        Ok(id)
    }
    fn validate_interfaces(
        &self,
        component: &Component,
        view: &View,
    ) -> Result<()> {
        let mut known = self
            .state
            .fibers
            .values()
            .flat_map(|f| {
                f.component
                    .spec
                    .inject
                    .keys()
                    .chain(&f.component.spec.provide)
                    .map(|key| Slot(*key, f.view.realm(*key)))
            })
            .collect::<Vec<_>>();
        for key in component.spec.inject.keys().chain(&component.spec.provide) {
            let slot = Slot(*key, view.realm(*key));
            if known.iter().any(|s| {
                s.0.name == key.name
                    && s.0.identity == key.identity
                    && s.1 == slot.1
                    && s.0.ty != key.ty
            }) {
                return Err(Error::TypeMismatch(key.name));
            }
            known.push(slot);
        }
        Ok(())
    }
    fn remove(&mut self, id: FiberId) -> Result<()> {
        let f = self.state.fibers.get(&id).ok_or(Error::UnknownFiber(id))?;
        if !f.retired
            || !matches!(f.state, FiberState::Inactive | FiberState::Failed)
            || !f.bindings.is_empty()
            || !f.receipts.is_empty()
            || f.busy
            || f.calls != 0
            || self.state.fibers.values().any(|f| f.parent == Some(id))
        {
            return Err(Error::NotRemovable(id));
        }
        let parent = f.parent.zip(f.parent_receipt);
        let changes_discovery = !f.component.spec.provide.is_empty();
        self.state.fibers.remove(&id);
        if changes_discovery {
            self.state.revision += 1;
        }
        // 子组件已退役且全部资源排空，父级对应逆操作只剩UnknownFiber→Ok，可一并回收
        if let Some((parent, receipt)) = parent
            && let Some(owner) = self.state.fibers.get_mut(&parent)
        {
            owner.receipts.retain(|entry| entry.id != receipt);
        }
        self.state
            .reservations
            .retain(|_, provider| *provider != id);
        Ok(())
    }
    pub(super) fn collect_discarded(&mut self) -> bool {
        let ids = self
            .state
            .fibers
            .iter()
            .filter_map(|(id, fiber)| {
                fiber.discard_when_inactive.then_some(*id)
            })
            .collect::<Vec<_>>();
        let mut changed = false;
        for id in ids {
            if self.remove(id).is_ok() {
                changed = true;
            }
        }
        changed
    }
    fn provide(
        &mut self,
        who: BindingId,
        key: crate::key::ErasedKey,
        value: Value,
    ) -> Result<()> {
        self.state.check(who, false)?;
        let f = self.state.fiber(who)?;
        if !f.component.spec.provide.contains(&key) {
            return Err(Error::UndeclaredProvision(key.name));
        }
        let slot = Slot(key, f.view.realm(key));
        if f.bindings.contains_key(&slot) {
            return Err(Error::ProviderConflict(key.name));
        }
        if value.as_ref().type_id() != key.ty {
            return Err(Error::TypeMismatch(key.name));
        }
        self.state
            .fibers
            .get_mut(&who.fiber)
            .expect("live owner")
            .bindings
            .insert(slot, value);
        let runtime = self.runtime.clone();
        self.receipt(
            who.fiber,
            format!("provide {}", key.name),
            Undo::new(move |_| async move {
                runtime
                    .request(|reply| Command::Withdraw(who, key, reply))
                    .await
            }),
        );
        Ok(())
    }
    fn invoke(
        &mut self,
        who: BindingId,
        label: String,
        value: Value,
        policy: Option<Policy>,
        invoke: super::protocol::Invoke,
        reply: Reply<Value>,
    ) {
        self.state
            .fibers
            .get_mut(&who.fiber)
            .expect("live owner")
            .calls += 1;
        self.state
            .fibers
            .get_mut(&who.fiber)
            .expect("live owner")
            .operations
            .push(label.clone());
        let task = self
            .runtime
            .spawn(async move { invoke(value, policy).await });
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = task.await.unwrap_or_else(|error| {
                Err(Error::TaskPanicked(error.to_string()))
            });
            let _ = events.send(Event::Call(who, label, result, reply));
        });
    }
}
