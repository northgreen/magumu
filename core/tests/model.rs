//! 有界无环依赖调度与纯参考模型对照；只在无失败且服务完整的假设下比较
mod support;
use composition_core::*;
use proptest::prelude::*;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use support::*;

const KEYS: [Key<u8>; 6] = [
    Key::new("n0"),
    Key::new("n1"),
    Key::new("n2"),
    Key::new("n3"),
    Key::new("n4"),
    Key::new("n5"),
];

fn node(index: usize, mask: u8, live: Arc<Vec<AtomicUsize>>) -> Component {
    let mut spec = ComponentSpec::new().provide(KEYS[index]);
    for (dep, key) in KEYS.iter().enumerate().take(index) {
        if mask & (1 << dep) != 0 {
            spec = spec.inject(*key);
        }
    }
    component(&format!("node{index}"), spec, move |ctx| {
        let live = live.clone();
        async move {
            ctx.effect("live", move || async move {
                assert_eq!(live[index].fetch_add(1, Ordering::SeqCst), 0);
                Ok(Effect::new(
                    (),
                    Undo::new(move |_| async move {
                        assert_eq!(
                            live[index].fetch_sub(1, Ordering::SeqCst),
                            1
                        );
                        Ok(())
                    }),
                ))
            })
            .await?;
            ctx.provide(KEYS[index], index as u8).await
        }
    })
}

fn expected(masks: &[u8], retired: &[bool]) -> Vec<bool> {
    let mut active = vec![false; masks.len()];
    for i in 0..masks.len() {
        active[i] = !retired[i]
            && (0..i).all(|j| masks[i] & (1 << j) == 0 || active[j]);
    }
    active
}

async fn schedule(
    masks: &[u8],
    ranks: &[u8],
    retire_mask: u8,
    early: bool,
) -> Vec<(FiberState, usize)> {
    let rt = Runtime::new();
    let n = masks.len();
    let live =
        Arc::new((0..n).map(|_| AtomicUsize::new(0)).collect::<Vec<_>>());
    let mut order = (0..n).collect::<Vec<_>>();
    order.sort_by_key(|i| ranks[*i]);
    let mut ids = vec![None; n];
    let mut retired = vec![false; n];
    for i in order {
        let id = rt
            .insert(node(i, masks[i], live.clone()), View::default())
            .await
            .unwrap();
        ids[i] = Some(id);
        if early && retire_mask & (1 << i) != 0 {
            rt.retire(id).await.unwrap();
            retired[i] = true;
        }
        // Each quiescent prefix is checked against a separate dataflow model.
        let s = settled(&rt).await;
        let missing = (0..n)
            .map(|j| retired[j] || ids[j].is_none())
            .collect::<Vec<_>>();
        let active = expected(masks, &missing);
        for j in 0..n {
            assert_eq!(live[j].load(Ordering::SeqCst), usize::from(active[j]));
            if let Some(id) = ids[j] {
                assert_eq!(
                    s.get(id).unwrap().state,
                    if active[j] {
                        FiberState::Active
                    } else {
                        FiberState::Inactive
                    }
                );
            }
        }
    }
    if !early {
        for i in (0..n).rev() {
            if retire_mask & (1 << i) != 0 {
                rt.retire(ids[i].unwrap()).await.unwrap();
                retired[i] = true;
            }
            let s = settled(&rt).await;
            let active = expected(masks, &retired);
            for j in 0..n {
                assert_eq!(
                    live[j].load(Ordering::SeqCst),
                    usize::from(active[j])
                );
                let f = s.get(ids[j].unwrap()).unwrap();
                for (_, binding) in &f.committed {
                    assert_eq!(
                        s.get(binding.fiber).unwrap().state,
                        FiberState::Active
                    );
                }
            }
        }
    }
    let s = settled(&rt).await;
    let result = (0..n)
        .map(|i| {
            (
                s.get(ids[i].unwrap()).unwrap().state,
                live[i].load(Ordering::SeqCst),
            )
        })
        .collect();
    rt.shutdown().await.unwrap();
    assert!(live.iter().all(|v| v.load(Ordering::SeqCst) == 0));
    result
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]
    #[test]
    fn bounded_dag_schedules_match_reference_and_converge(
        masks in prop::collection::vec(any::<u8>(),1..7),
        ranks in prop::collection::vec(any::<u8>(),6),
        retire in any::<u8>(),
    ) {
        let runtime=tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let first=schedule(&masks,&ranks,retire,true).await;
            let mut reverse=ranks.clone();reverse.reverse();
            let second=schedule(&masks,&reverse,retire,false).await;
            assert_eq!(first,second);
        });
    }
}
