//! 将已确认的撤回草稿恢复到原输入 Buffer。
use super::*;
use magumu_session_api::{Agent, Command, ImageRef};
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4))]
    #[test]
    fn withdrawn_draft_restores_text_and_image_to_original_buffer(
        body in "[a-z一-龥]{1,24}", draft in "[a-z一-龥]{1,24}",
        digest in "[a-f0-9]{64}",
    ) {
        restore_scenario(body, draft, digest);
    }
}

fn restore_scenario(body: String, draft: String, digest: String) {
    let root = tempfile::tempdir().unwrap();
    let image = ImageRef {
        digest,
        mime: "image/png".into(),
        width: 1,
        height: 1,
        bytes: 70,
        source: "剪贴板".into(),
    };
    let mut snapshot = Snapshot::default();
    for id in 1..=2 {
        snapshot.agents.insert(
            id,
            Agent {
                id,
                name: format!("主体{id}"),
                role: "reader".into(),
                model: "local".into(),
                workspace: root.path().into(),
                session: id + 10,
                current: None,
                queue: vec![],
                revision: 0,
                enabled: true,
                backend: None,
            },
        );
    }
    let mut ui = Ui::new(Snapshot::default());
    ui.update(snapshot);
    let original = ui.agent_buffers[&1].editor;
    let other = ui.agent_buffers[&2].editor;
    ui.replace_editor_text(original, draft.clone()).unwrap();
    ui.replace_editor_text(other, "另一主体草稿".into())
        .unwrap();
    assert!(matches!(
        ui.command("/withdraw 20".into()).unwrap(),
        Some(Command::WithdrawInput { id: Some(20), .. })
    ));
    let withdrawn = WithdrawnDraft {
        agent: 1,
        text: body.clone(),
        images: vec![image.clone()],
    };
    let stale_targets = [(1, other)].into_iter().collect();
    assert!(matches!(
        restore_checked(&mut ui, withdrawn.clone(), &stale_targets),
        Err(Error::InvalidTransition(_))
    ));
    let targets = [(1, original), (2, other)].into_iter().collect();
    restore_checked(&mut ui, withdrawn, &targets).unwrap();
    let restored = ui
        .desktop
        .buffer(original)
        .unwrap()
        .content
        .pane
        .as_ref()
        .unwrap();
    assert_eq!(restored.editor.text, format!("{body}\n{draft}"));
    assert_eq!(restored.attachments, vec![image]);
    let preserved = ui
        .desktop
        .buffer(other)
        .unwrap()
        .content
        .pane
        .as_ref()
        .unwrap();
    assert_eq!(preserved.editor.text, "另一主体草稿");
    assert!(preserved.attachments.is_empty());
}
