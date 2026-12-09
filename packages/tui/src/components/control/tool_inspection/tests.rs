//! 原输入目标、过期修订及受管查询清理回归。
use super::*;
use proptest::prelude::*;
#[path = "lifecycle_tests.rs"]
mod lifecycle_tests;

fn fixture() -> (Ui, CommandInput) {
    let mut snapshot = magumu_session_api::Snapshot::default();
    snapshot.agents.insert(
        1,
        magumu_session_api::Agent {
            backend: None,
            id: 1,
            name: "inspect".into(),
            role: "reader".into(),
            model: "local".into(),
            workspace: std::env::temp_dir(),
            session: 2,
            current: None,
            queue: vec![],
            revision: 3,
            enabled: true,
        },
    );
    let ui = Ui::new(snapshot);
    let window = ui.desktop.focused().unwrap();
    let request = CommandInput {
        buffer: Some(ui.desktop.window(window).unwrap().buffer.0),
        window: Some(window.0),
        agent: Some(1),
        text: "/inspect tools".into(),
    };
    (ui, request)
}
proptest! {
    #[test]
    fn changing_input_or_agent_revision_discards_the_frozen_target(
        change_input in any::<bool>(), delta in 1u64..1000,
    ) {
        let (mut ui, request) = fixture();
        let target = Target::capture(&ui, &request).unwrap();
        prop_assert!(target.accepts(&ui));
        if change_input {
            ui.desktop.buffer_mut(target.buffer).unwrap().revision += delta;
        } else {
            ui.snapshot.agents.get_mut(&1).unwrap().revision += delta;
        }
        prop_assert!(!target.accepts(&ui));
    }
}

#[test]
fn closed_or_rebound_window_rejects_the_result() {
    for close in [false, true] {
        let (mut ui, request) = fixture();
        let target = Target::capture(&ui, &request).unwrap();
        if close {
            ui.close_window(target.window).unwrap();
        } else {
            let buffer = ui
                .desktop
                .create_buffer("changed", crate::AppBuffer::extension());
            ui.bind_window(target.window, buffer).unwrap();
        }
        assert!(!target.accepts(&ui));
    }
}

#[test]
fn report_identity_and_revision_must_match_the_current_snapshot() {
    let (mut ui, request) = fixture();
    ui.snapshot.sequence = 10;
    let target = Target::capture(&ui, &request).unwrap();
    assert!(target.accepts_report(&ui, 1, 10));
    assert!(!target.accepts_report(&ui, 2, 10));
    assert!(!target.accepts_report(&ui, 1, 9));
    ui.snapshot.sequence = 11;
    assert!(!target.accepts_report(&ui, 1, 10));
}

#[test]
fn replaced_request_and_rebound_window_reject_the_old_ticket() {
    let (mut ui, _) = fixture();
    ui.help_lines(253, "INSPECT TOOLS", vec![]).unwrap();
    let window = ui.desktop.focused().unwrap();
    let buffer = ui.desktop.window(window).unwrap().buffer;
    let loading =
        crate::tool_inspection::State::loading(CancellationToken::new());
    let ticket = loading.ticket.clone();
    ui.desktop.buffer_mut(buffer).unwrap().content.inspection = Some(loading);
    assert!(owns_loading(&ui, window, buffer, &ticket));
    ui.desktop.buffer_mut(buffer).unwrap().content.inspection = Some(
        crate::tool_inspection::State::loading(CancellationToken::new()),
    );
    assert!(!owns_loading(&ui, window, buffer, &ticket));
    let latest = ui
        .desktop
        .buffer(buffer)
        .unwrap()
        .content
        .inspection
        .as_ref()
        .unwrap()
        .ticket
        .clone();
    let other = ui
        .desktop
        .create_buffer("replacement", crate::AppBuffer::extension());
    ui.bind_window(window, other).unwrap();
    assert!(!owns_loading(&ui, window, buffer, &latest));
}

#[tokio::test]
async fn cancelled_and_failed_queries_release_managed_scopes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let root =
                app.scope_root("tools-inspect-test", vec![]).await.unwrap();
            let (ui, request) = fixture();
            let target = Target::capture(&ui, &request).unwrap();
            for cancelled in [true, false] {
                let cancel = CancellationToken::new();
                if cancelled {
                    cancel.cancel();
                }
                let result = tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    query(
                        &app,
                        &root.context(),
                        &cancel,
                        &target,
                        ToolInspectionMode::Enabled,
                    ),
                )
                .await
                .unwrap();
                assert!(result.is_err());
            }
            root.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
