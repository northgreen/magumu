//! 发现切换的生命周期收尾：只提升完全被替换的受管所有权根
use composition_core::{FiberId, Snapshot};
use std::collections::BTreeSet;

/// core退役服务owner会逆序清理其真实后代；不能只切走祖先服务却保留其子服务
/// 调用方必须把这些服务纳入同一批次，或先单独替换子服务
pub fn check_replacement(
    snapshot: &Snapshot,
    displaced: &[FiberId],
) -> composition_compat::Result<()> {
    for root in displaced {
        let owned = subtree(snapshot, *root);
        if snapshot.fibers.iter().any(|status| {
            owned.contains(&status.id)
                && !status.retired
                && !status.provided.is_empty()
                && !displaced.contains(&status.id)
        }) {
            return Err(composition_compat::Error::InvalidOperation(
                "替换服务祖先须同时覆盖其存活子服务，或先替换子服务".into(),
            ));
        }
    }
    Ok(())
}

fn subtree(snapshot: &Snapshot, root: FiberId) -> BTreeSet<FiberId> {
    let mut owned = BTreeSet::from([root]);
    loop {
        let before = owned.len();
        for status in &snapshot.fibers {
            if status.parent.is_some_and(|parent| owned.contains(&parent)) {
                owned.insert(status.id);
            }
        }
        if owned.len() == before {
            return owned;
        }
    }
}

/// 仅当本次命中子树且所有剩余服务owner均被切走时，才回收整个装配
/// 部分替换保留无导出祖先和未受影响的兄弟；已退役节点不再拥有剩余服务
pub fn covered_roots(
    snapshot: &Snapshot,
    managed: &[FiberId],
    displaced: &[FiberId],
) -> Vec<FiberId> {
    managed
        .iter()
        .copied()
        .filter(|root| {
            let owned = subtree(snapshot, *root);
            let touched = displaced.iter().any(|id| owned.contains(id));
            touched
                && snapshot
                    .fibers
                    .iter()
                    .filter(|status| {
                        owned.contains(&status.id)
                            && !status.retired
                            && !status.provided.is_empty()
                    })
                    .all(|status| displaced.contains(&status.id))
        })
        .collect()
}

/// 完整旧根与未受其覆盖的服务节点合并；避免重复请求父子退役
pub fn retirement_roots(
    snapshot: &Snapshot,
    covered: &[FiberId],
    displaced: &[FiberId],
) -> Vec<FiberId> {
    let owned = covered
        .iter()
        .flat_map(|root| subtree(snapshot, *root))
        .collect::<BTreeSet<_>>();
    covered
        .iter()
        .copied()
        .chain(displaced.iter().copied().filter(|id| !owned.contains(id)))
        .collect()
}
