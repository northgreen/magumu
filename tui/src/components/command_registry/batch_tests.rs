//! 随机批次的失败原子性、精确回收和真实core候选cutover。
use super::*;
use proptest::prelude::*;
use std::collections::BTreeSet;

fn registry(app: &Application) -> Rc<Registry> {
    let (changes, _) = tokio::sync::watch::channel(0);
    Rc::new(Registry {
        desktop: RefCell::new(None),
        entries: Default::default(),
        next: std::cell::Cell::new(1),
        runtime: app.runtime(),
        changes,
    })
}
fn callback(
    app: &Application,
    owner: &GuestContext,
) -> ObjectRef<CommandHandler> {
    ObjectRef::new(
        Object::export(
            &app.executor(),
            owner.clone(),
            handler_contract(),
            |_, _, _| {
                Box::pin(async {
                    Ok(Effect::read(
                        Ok::<_, Error>(Execution::Notice("test".into()))
                            .into_value()?,
                    ))
                })
            },
        )
        .unwrap(),
    )
    .unwrap()
}
fn registration(id: u16, callback: &ObjectRef<CommandHandler>) -> Registration {
    Registration {
        spec: SlashCommand {
            name: format!("/batch_{id}"),
            usage: String::new(),
            syntax: Default::default(),
            description: "batch".into(),
            shortcut: None,
            generation: 0,
        },
        callback: callback.clone(),
        completer: None,
    }
}
fn run(future: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(future));
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn random_batch_names_are_atomic(
        ids in proptest::collection::vec(0u16..48, 1..40),
    ) {
        run(async {
            let app = Application::new();
            app.start().await.unwrap();
            let scope = app.scope_root("batch.names", vec![]).await.unwrap();
            let caller = scope.context();
            let callback = callback(&app, &caller);
            let registry = registry(&app);
            let unique = ids.iter().collect::<BTreeSet<_>>().len() == ids.len();
            let registrations = ids.iter()
                .map(|id| registration(*id, &callback)).collect();
            let result = registry.clone().register_batch(
                caller.clone(), registrations, true, true,
            ).await;
            if unique {
                let mut effect = result.unwrap();
                assert_eq!(registry.entries.borrow().len(), ids.len());
                effect.undo.take().unwrap()(caller.clone()).await.unwrap();
            } else {
                assert!(result.is_err());
                assert_eq!(registry.next.get(), 1);
            }
            assert!(registry.entries.borrow().is_empty());
            drop((callback, registry));
            scope.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        });
    }
    #[test]
    fn random_shortcut_conflicts_leave_no_prefix(
        count in 2usize..40,
        position in any::<usize>(),
    ) {
        run(async {
            let app = Application::new();
            app.start().await.unwrap();
            let scope = app.scope_root("batch.shortcuts", vec![]).await.unwrap();
            let caller = scope.context();
            let callback = callback(&app, &caller);
            let registry = registry(&app);
            let mut registrations = (0..count)
                .map(|id| registration(id as u16, &callback))
                .collect::<Vec<_>>();
            let index = 1 + position % (count - 1);
            registrations[0].spec.shortcut = Some("F12".into());
            registrations[index].spec.shortcut = Some("f12".into());
            assert!(registry.clone().register_batch(
                caller.clone(), registrations, true, true,
            ).await.is_err());
            assert!(registry.entries.borrow().is_empty());
            assert_eq!(registry.next.get(), 1);
            let mut first = registry.clone().register_batch(
                caller.clone(), vec![registration(0, &callback)], true, true,
            ).await.unwrap();
            assert!(registry.entries.remove_owned("/batch_0", caller.identity()));
            let mut second = registry.clone().register_batch(
                caller.clone(), vec![registration(0, &callback)], true, true,
            ).await.unwrap();
            let generation = registry.entries.borrow()["/batch_0"].spec.generation;
            first.undo.take().unwrap()(caller.clone()).await.unwrap();
            assert_eq!(
                registry.entries.borrow()["/batch_0"].spec.generation,
                generation,
            );
            second.undo.take().unwrap()(caller.clone()).await.unwrap();
            assert!(registry.entries.borrow().is_empty());
            drop((callback, registry));
            scope.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        });
    }
    #[test]
    fn random_candidate_batches_remain_private_and_survive_old_undo(
        count in 1u16..32,
    ) {
        run(candidate_cutover(count));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]
    #[test]
    fn snapshot_before_new_owner_rejects_name_and_shortcut(
        id in any::<u16>(),
        // F1到F4默认空闲，避免生成已被内置动作占用的快捷键。
        function_key in 1u8..5,
    ) {
        run(async {
            let app = Application::new();
            app.start().await.unwrap();
            let first = app.scope_root("snapshot.first", vec![]).await.unwrap();
            let registry = registry(&app);
            let threshold = registry.next.get();
            let status = app.runtime().status().await.unwrap();

            // 模拟status已取出、调用者尚未恢复时新owner完成登记。
            let second = app.scope_root("snapshot.new", vec![]).await.unwrap();
            let owner = second.context();
            assert!(status.get(owner.identity().fiber).is_none());
            let callback = callback(&app, &owner);
            let mut item = registration(id, &callback);
            let name = item.spec.name.clone();
            let shortcut = format!("F{function_key}");
            item.spec.shortcut = Some(shortcut.clone());
            let mut effect = registry.clone().register_batch(
                owner.clone(), vec![item], true, true,
            ).await.unwrap();
            let generation = registry.entries.borrow()[&name].spec.generation;

            assert!(registry.validate_conflicts(
                &first.context(), &status, threshold,
                &BTreeSet::from([name.clone()]), &Default::default(),
            ).is_err());
            let key = parse_key(&shortcut).unwrap();
            assert!(registry.validate_conflicts(
                &first.context(), &status, threshold, &Default::default(),
                &std::collections::HashSet::from([(key.code, key.modifiers)]),
            ).is_err());
            let entry = registry.entries.borrow()[&name].clone();
            assert_eq!(entry.owner.identity(), owner.identity());
            assert_eq!(entry.spec.generation, generation);

            effect.undo.take().unwrap()(owner).await.unwrap();
            drop((entry, callback, registry));
            second.close().await.unwrap();
            first.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        });
    }
}

#[derive(composition_host::Component)]
struct Probe {}
#[component_interface(namespace = "test", name = "command_batch", version = 1)]
impl Probe {
    pub fn ready(&self) -> composition_compat::Result<()> {
        Ok(())
    }
}
async fn candidate_cutover(count: u16) {
    let app = Application::new();
    app.start().await.unwrap();
    let old_scope = app.scope_root("batch.old", vec![]).await.unwrap();
    let old_service = app
        .install_in::<Probe>(&old_scope.context(), ProbeInputs {})
        .await
        .unwrap();
    let key = app
        .interfaces()
        .service_key("test.command_batch/v1")
        .unwrap();
    let old = app
        .provider("test.command_batch/v1")
        .await
        .unwrap()
        .unwrap();
    let staging = composition_core::View::default()
        .isolate_service(key, composition_core::RealmId::new())
        .stage_publication(vec![old, old_scope.context().identity()]);
    let candidate_scope = app
        .scope_view("batch.new", vec![], staging.clone())
        .await
        .unwrap();
    let candidate_service = app
        .install_in::<Probe>(&candidate_scope.context(), ProbeInputs {})
        .await
        .unwrap();
    let registry = registry(&app);
    let old_callback = callback(&app, &old_scope.context());
    let candidate_callback = callback(&app, &candidate_scope.context());
    let items = |callback: &ObjectRef<CommandHandler>| {
        (0..count)
            .map(|id| registration(id, callback))
            .collect::<Vec<_>>()
    };
    let mut old_effect = registry
        .clone()
        .register_batch(old_scope.context(), items(&old_callback), true, true)
        .await
        .unwrap();
    let old_generation = registry.entries.borrow()["/batch_0"].spec.generation;
    // 失败候选前缀全部丢弃，旧批次保持原代次。
    let mut invalid = items(&candidate_callback);
    invalid.last_mut().unwrap().spec.description.clear();
    assert!(
        registry
            .clone()
            .register_batch(candidate_scope.context(), invalid, true, true)
            .await
            .is_err()
    );
    assert_eq!(
        registry.entries.borrow()["/batch_0"].spec.generation,
        old_generation
    );
    let mut candidate_effect = registry
        .clone()
        .register_batch(
            candidate_scope.context(),
            items(&candidate_callback),
            true,
            true,
        )
        .await
        .unwrap();
    assert_eq!(
        registry.entries.borrow()["/batch_0"].spec.generation,
        old_generation
    );
    let candidate =
        app.runtime().provider(key, staging).await.unwrap().unwrap();
    let revision = app.runtime().discovery_revision().await.unwrap();
    app.runtime()
        .cutover(
            revision,
            vec![composition_core::DiscoveryChange {
                key,
                expected: Some(old),
                candidate,
                view: composition_core::View::default(),
            }],
        )
        .await
        .unwrap();
    assert_ne!(
        registry.entries.borrow()["/batch_0"].spec.generation,
        old_generation
    );
    old_effect.undo.take().unwrap()(old_scope.context())
        .await
        .unwrap();
    assert_eq!(registry.entries.borrow().len(), count as usize);
    assert!(
        registry
            .entries
            .borrow()
            .values()
            .all(|entry| entry.owner.identity()
                == candidate_scope.context().identity())
    );
    candidate_effect.undo.take().unwrap()(candidate_scope.context())
        .await
        .unwrap();
    assert!(registry.entries.borrow().is_empty());
    drop((
        registry,
        old_callback,
        candidate_callback,
        old_service,
        candidate_service,
    ));
    candidate_scope.close().await.unwrap();
    old_scope.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

#[tokio::test]
async fn failed_batch_notification_keeps_undo_and_original_error() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let scope =
                app.scope_root("batch.notification", vec![]).await.unwrap();
            let caller = scope.context();
            let callback = callback(&app, &caller);
            let registry = registry(&app);
            let notifications = Rc::new(std::cell::Cell::new(0));
            let counter = notifications.clone();
            let desktop = Object::export(
                &app.executor(),
                caller.clone(),
                crate::components::control::contract(),
                move |_, method, _| {
                    let dirty = method == "commands_dirty";
                    if dirty {
                        counter.set(counter.get() + 1);
                    }
                    Box::pin(async move {
                        Ok(if dirty {
                            Effect::failed(
                                composition_compat::Error::Closed,
                                None,
                            )
                        } else {
                            Effect::read(Wire::Null)
                        })
                    })
                },
            )
            .unwrap();
            *registry.desktop.borrow_mut() = Some(
                crate::components::control::ControlClient::new(
                    desktop,
                    caller.clone(),
                )
                .unwrap(),
            );
            let mut effect = typed_registration(
                registry
                    .clone()
                    .register_batch(
                        caller.clone(),
                        (0..8).map(|id| registration(id, &callback)).collect(),
                        true,
                        true,
                    )
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert!(effect.value.is_err());
            assert_eq!(notifications.get(), 1);
            assert_eq!(registry.entries.borrow().len(), 8);
            effect.undo.take().unwrap()(caller).await.unwrap();
            assert!(registry.entries.borrow().is_empty());
            drop((callback, registry));
            scope.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn full_budget_and_pending_budget_fail_atomically() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let scope = app.scope_root("batch.capacity", vec![]).await.unwrap();
            let caller = scope.context();
            let callback = callback(&app, &caller);
            let registry = registry(&app);
            let mut effect = registry
                .clone()
                .register_batch(
                    caller.clone(),
                    (0..256).map(|id| registration(id, &callback)).collect(),
                    true,
                    true,
                )
                .await
                .unwrap();
            assert_eq!(registry.entries.borrow().len(), 256);
            let next = registry.next.get();
            assert!(
                registry
                    .clone()
                    .register_batch(
                        caller.clone(),
                        vec![registration(256, &callback)],
                        true,
                        true
                    )
                    .await
                    .is_err()
            );
            assert_eq!(registry.entries.borrow().len(), 256);
            assert_eq!(registry.next.get(), next);
            effect.undo.take().unwrap()(caller.clone()).await.unwrap();
            // 隔离候选也计入同一256项预算，失败批次没有可见前缀。
            let view =
                composition_core::View::default().stage_publication(vec![]);
            let pending =
                app.scope_view("batch.pending", vec![], view).await.unwrap();
            let pending_callback = self::callback(&app, &pending.context());
            let mut pending_effect = registry
                .clone()
                .register_batch(
                    pending.context(),
                    (0..255)
                        .map(|id| registration(id, &pending_callback))
                        .collect(),
                    true,
                    true,
                )
                .await
                .unwrap();
            assert!(registry.entries.borrow().is_empty());
            let next = registry.next.get();
            assert!(
                registry
                    .clone()
                    .register_batch(
                        caller.clone(),
                        vec![
                            registration(255, &callback),
                            registration(256, &callback)
                        ],
                        true,
                        true
                    )
                    .await
                    .is_err()
            );
            assert!(registry.entries.borrow().is_empty());
            assert_eq!(registry.next.get(), next);
            pending_effect.undo.take().unwrap()(pending.context())
                .await
                .unwrap();
            assert!(registry.entries.all().is_empty());
            drop((callback, pending_callback, registry));
            pending.close().await.unwrap();
            scope.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
