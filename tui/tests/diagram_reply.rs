//! 外部renderer产物不能绕过代次、语义组、终端安全和展开预算
use magumu_tui::diagram::*;
fn request() -> Request {
    Request {
        source: "flowchart LR\n A-->B".into(),
        generation: 4,
        options: Options::default(),
    }
}
fn reply() -> Reply {
    Reply {
        generation: 4,
        backend: "test".into(),
        rows: vec![Row {
            text: "SAFE".into(),
            group: "diagram.text".into(),
        }],
        columns: 4,
        source_detail: false,
        failure: None,
        diagnostic: String::new(),
    }
}
#[test]
fn diagram_external_reply_uses_same_budget_and_terminal_boundary() {
    assert!(checked_reply(&request(), reply()).failure.is_none());
    let mut empty = reply();
    empty.rows.clear();
    empty.columns = 0;
    assert_eq!(
        checked_reply(&request(), empty).failure,
        Some(Failure::Backend)
    );
    let mut wrong_generation = reply();
    wrong_generation.generation = 3;
    assert_eq!(
        checked_reply(&request(), wrong_generation).failure,
        Some(Failure::StaleGeneration)
    );
    for unsafe_text in ["\u{1b}[31m", "a\nb", "\r"] {
        let mut broken = reply();
        broken.rows[0].text = unsafe_text.into();
        assert_eq!(
            checked_reply(&request(), broken).failure,
            Some(Failure::GridBudget)
        );
    }
    let mut wrong_group = reply();
    wrong_group.rows[0].group = "ui.selected".into();
    assert_eq!(
        checked_reply(&request(), wrong_group).failure,
        Some(Failure::GridBudget)
    );
    let mut wrong_geometry = reply();
    wrong_geometry.columns = 1;
    assert_eq!(
        checked_reply(&request(), wrong_geometry).failure,
        Some(Failure::GridBudget)
    );
    let mut wrong_mode = reply();
    wrong_mode.source_detail = true;
    assert_eq!(
        checked_reply(&request(), wrong_mode).failure,
        Some(Failure::Backend)
    );
}
