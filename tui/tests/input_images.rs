//! 图片草稿归编辑Buffer，不归窗口；纯文本粘贴不解析图片路径
use magumu_orchestration::{Agent, Command, ContentBlock, ImageRef, Snapshot};
use magumu_tui::{Ui, framework::Axis};

fn ui() -> Ui {
    let mut snapshot = Snapshot::default();
    snapshot.agents.insert(
        1,
        Agent {
            backend: None,
            id: 1,
            name: "draft".into(),
            role: "reviewer".into(),
            model: "text".into(),
            workspace: ".".into(),
            session: 1,
            current: None,
            queue: vec![],
            revision: 0,
            enabled: true,
        },
    );
    Ui::new(snapshot)
}
fn image() -> ImageRef {
    ImageRef {
        digest: "a".repeat(64),
        mime: "image/png".into(),
        width: 4,
        height: 3,
        bytes: 64,
        source: "clipboard".into(),
    }
}
#[test]
fn shared_windows_keep_draft_until_explicit_submit() {
    let mut ui = ui();
    ui.focus_editor().unwrap();
    ui.pane().attachments.push(image());
    let first = ui.desktop.focused().unwrap();
    ui.split_focused(Axis::Horizontal).unwrap();
    assert_eq!(ui.pane().attachments.len(), 1);
    ui.focus_window(first).unwrap();
    assert_eq!(ui.pane().attachments.len(), 1);
    let original = "  查看图片\n原始正文\t ";
    let command = ui.command(original.into()).unwrap().unwrap();
    let Command::SendMessage {
        agent,
        text,
        blocks,
    } = command
    else {
        panic!("附件必须通过类型化命令提交")
    };
    assert_eq!(blocks.len(), 1);
    assert_eq!(agent, 1);
    assert_eq!(text.as_bytes(), original.as_bytes());
    assert_eq!(blocks, vec![ContentBlock::Image { image: image() }]);
    assert!(ui.pane().attachments.is_empty());
}
#[test]
fn delete_escape_cancel_and_image_only_submission_have_explicit_meaning() {
    let mut ui = ui();
    ui.focus_editor().unwrap();
    ui.pane().attachments.push(image());
    let escape = magumu_tui::keymap::parse_key("Esc").unwrap();
    magumu_tui::key_action(&mut ui, escape).unwrap();
    assert_eq!(ui.pane().attachments.len(), 1);
    let remove = magumu_tui::keymap::parse_key("Alt+Backspace").unwrap();
    magumu_tui::key_action(&mut ui, remove).unwrap();
    assert!(ui.pane().attachments.is_empty());
    ui.pane().attachments.push(image());
    let cancel = magumu_tui::keymap::parse_key("Ctrl+c").unwrap();
    magumu_tui::key_action(&mut ui, cancel).unwrap();
    assert!(ui.pane().attachments.is_empty());
    ui.pane().attachments.push(image());
    assert!(matches!(
        ui.command(String::new()).unwrap(),
        Some(Command::SendMessage { agent: 1, text, blocks })
            if text == "请查看附图"
                && blocks == vec![ContentBlock::Image { image: image() }]
    ));
}
#[test]
fn pasted_plain_path_does_not_read_a_file() {
    let mut ui = ui();
    ui.focus_editor().unwrap();
    let command = ui.command("/tmp/some-image.png".into());
    assert!(command.is_err(), "斜杠路径是未知命令，不是隐式图片协议");
    let Some(Command::SendMessage {
        agent,
        text,
        blocks,
    }) = ui.command("file.png".into()).unwrap()
    else {
        panic!("纯文字")
    };
    assert_eq!(agent, 1);
    assert_eq!(text, "file.png");
    assert!(blocks.is_empty());
    assert!(ui.pane().attachments.is_empty());
}

#[test]
fn invalid_attachment_keeps_draft_on_failed_submission() {
    let mut ui = ui();
    ui.focus_editor().unwrap();
    let mut invalid = image();
    invalid.digest = "invalid".into();
    ui.pane().attachments.push(invalid.clone());
    ui.pane().editor.insert("  保留原始草稿\n");
    let draft = ui.pane().editor.text.clone();
    assert!(ui.command(draft.clone()).is_err());
    assert_eq!(ui.pane().editor.text.as_bytes(), draft.as_bytes());
    assert_eq!(ui.pane().attachments, vec![invalid]);
}
