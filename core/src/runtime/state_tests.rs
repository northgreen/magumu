//! 对照原解析器逐一比较实时目标，覆盖空目标、缺失、退休、错误和代次变化。
use super::*;
use crate::{
    Activation, BoxFuture, Component, ComponentSpec, Context, Key, Step, View,
};
use std::sync::Arc;
struct Idle;
impl Activation for Idle {
    fn next(&mut self, _: Context) -> BoxFuture<'_, Result<Step>> {
        Box::pin(async { Ok(Step::done()) })
    }
}
fn fiber(spec: ComponentSpec) -> Fiber {
    Fiber::new(Component::new("test", spec, || Idle), None, View::default())
}
#[test]
fn borrowed_target_matches_allocating_reference_for_all_states() {
    compare_targets(false);
    compare_targets(true);
}
fn compare_targets(optional: bool) {
    let key = Key::<u64>::unique("test.target");
    let caller = FiberId(1);
    let provider = FiberId(2);
    let slot = Slot(key.erased(), View::default().realm(key.erased()));
    let mut state = State::default();
    let spec = if optional {
        ComponentSpec::new().inject_optional(key)
    } else {
        ComponentSpec::new().inject(key)
    };
    state.fibers.insert(caller, fiber(spec));
    state
        .fibers
        .insert(provider, fiber(ComponentSpec::new().provide(key)));
    for provider_state in [
        FiberState::Inactive,
        FiberState::Loading,
        FiberState::Active,
        FiberState::Unloading,
        FiberState::Failed,
        FiberState::Faulted,
    ] {
        for reserved in [false, true] {
            for bound in [false, true] {
                let source = state.fibers.get_mut(&provider).unwrap();
                source.state = provider_state;
                source.bindings.clear();
                if bound {
                    source.bindings.insert(slot, Arc::new(7u64));
                }
                state.reservations.clear();
                if reserved {
                    state.reservations.insert(slot, provider);
                }
                for retired in [false, true] {
                    for failed in [false, true] {
                        for target in [
                            None,
                            Some(BTreeMap::new()),
                            Some(BTreeMap::from([(key.erased(), None)])),
                            Some(BTreeMap::from([(
                                key.erased(),
                                Some(BindingId {
                                    fiber: provider,
                                    epoch: 0,
                                }),
                            )])),
                            Some(BTreeMap::from([(
                                key.erased(),
                                Some(BindingId {
                                    fiber: provider,
                                    epoch: 9,
                                }),
                            )])),
                        ] {
                            let fiber = state.fibers.get_mut(&caller).unwrap();
                            fiber.retired = retired;
                            fiber.error =
                                failed.then_some(Error::TargetChanged);
                            fiber.target = target;
                            assert_eq!(
                                state.target_is_current(caller),
                                state.target(caller)
                                    == state.fibers[&caller].target
                            );
                        }
                    }
                }
            }
        }
    }
    let empty = fiber(ComponentSpec::new());
    state.fibers.insert(caller, empty);
    assert!(!state.target_is_current(caller));
    state.fibers.get_mut(&caller).unwrap().target = Some(BTreeMap::new());
    assert!(state.target_is_current(caller));
    assert!(state.fibers[&caller].target_matches_committed());
}
