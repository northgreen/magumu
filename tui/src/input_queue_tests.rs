//! 撤回确认前保持草稿，确认后恢复所属 Buffer 的正文和图片。
use super::*;
use magumu_orchestration::{Agent, Command, ImageRef, Interjection};
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4))]
    #[test]
    fn actor_confirmation_restores_text_and_image_to_original_buffer(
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
    snapshot.interjections.push(Interjection {
        id: 20,
        agent: 1,
        session: 11,
        run: Some(30),
        delivered: false,
        withdrawn: false,
        text: body.clone(),
        blocks: vec![ContentBlock::Image {
            image: image.clone(),
        }],
    });
    let mut ui = Ui::new(Snapshot::default());
    ui.update(snapshot.clone());
    let original = ui.agent_buffers[&1].editor;
    let other = ui.agent_buffers[&2].editor;
    ui.replace_editor_text(original, draft.clone()).unwrap();
    ui.replace_editor_text(other, "另一主体草稿".into())
        .unwrap();
    assert!(restore(&mut ui, &snapshot, 20).is_err());
    assert!(matches!(
        ui.command("/withdraw 20".into()).unwrap(),
        Some(Command::WithdrawInput { id: Some(20), .. })
    ));
    snapshot.interjections[0].withdrawn = true;
    restore(&mut ui, &snapshot, 20).unwrap();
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
