//! 通用引用替换遵循租约、稳定去重及逐窗口视图恢复。
use magumu_tui::framework::*;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn session_tabs_replace_preserves_explicit_order_and_view(
        scroll in any::<u16>(),
        switches in prop::collection::vec(0usize..3, 100..300),
    ) {
        let mut desktop = Desktop::default();
        let buffers = (0..4).map(|_| desktop.create_buffer("", ()))
            .collect::<Vec<_>>();
        let leases = buffers.iter().map(|id| desktop.retain_buffer(*id).unwrap())
            .collect::<Vec<_>>();
        let tab = desktop.create_tab("layout");
        let window = desktop.add_tiled(tab, buffers[0], true).unwrap();
        desktop.bind(window, buffers[3]).unwrap();
        desktop.bind(window, buffers[0]).unwrap();
        desktop.viewport_mut(window).unwrap().scroll = scroll;
        let mut slot = buffers[0];
        for index in switches {
            let target = buffers[index];
            prop_assert!(desktop.replace_buffer_reference(window, slot, target)
                .unwrap());
            slot = target;
            prop_assert_eq!(desktop.window(window).unwrap()
                .buffer_tabs.as_ref().unwrap(), &vec![slot, buffers[3]]);
        }
        prop_assert!(!desktop.replace_buffer_reference(window, slot, buffers[3])
            .unwrap());
        prop_assert_eq!(desktop.window(window).unwrap()
            .buffer_tabs.as_ref().unwrap(), &vec![slot, buffers[3]]);
        desktop.replace_buffer_reference(window, slot, buffers[0]).unwrap();
        prop_assert_eq!(desktop.window(window).unwrap().viewport.scroll, scroll);
        for lease in leases { desktop.release_buffer(lease); }
        prop_assert!(desktop.buffer(buffers[0]).is_some());
        prop_assert!(desktop.buffer(buffers[3]).is_some());
        desktop.close_window(window).unwrap();
        prop_assert!(desktop.buffer(buffers[0]).is_none());
        prop_assert!(desktop.buffer(buffers[3]).is_none());
        prop_assert!(desktop.buffer(buffers[1]).is_none());
        prop_assert!(desktop.buffer(buffers[2]).is_none());
    }

    #[test]
    fn session_tabs_replace_rejects_missing_reference_atomically(
        title in "[a-z中]{1,20}",
    ) {
        let mut desktop = Desktop::default();
        let first = desktop.create_buffer("", ());
        let absent = desktop.create_buffer(title, ());
        let target = desktop.create_buffer("", ());
        let tab = desktop.create_tab("");
        let window = desktop.add_tiled(tab, first, true).unwrap();
        let before = desktop.window(window).unwrap().clone();
        prop_assert_eq!(desktop.replace_buffer_reference(window, absent, target),
            Err(FrameworkError::InvalidLayout));
        prop_assert_eq!(desktop.window(window).unwrap(), &before);
    }
}
