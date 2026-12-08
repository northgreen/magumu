//! 亲和分配与全局身份步长、临时主体回收解耦。
use super::*;
use proptest::prelude::*;

proptest! {
    #[test]
    fn identity_stride_and_temporary_cleanup_keep_rotating(
        domains in 1usize..=8,
        stride in 1u64..=64,
        requests in 16usize..=64,
    ) {
        let mut assignments = BTreeMap::new();
        let cursor = std::cell::Cell::new(0);
        for request in 0..requests {
            let agent = (request as u64 + 1) * stride;
            let slot = assign_execution_domain(
                &mut assignments, &cursor, agent, domains,
            );
            prop_assert_eq!(slot, request % domains);
            let repeated = assign_execution_domain(
                &mut assignments, &cursor, agent, domains,
            );
            prop_assert_eq!(repeated, slot);
            assignments.remove(&agent);
        }
        prop_assert!(assignments.is_empty());
    }
}
