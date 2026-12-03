//! 模型默认命令的语法、查询与可信管理命令投影。
use magumu_orchestration::{Command, Snapshot};
use magumu_tui::Ui;
#[test]
fn default_query_and_setting_use_the_same_syntax_as_execution() {
    let snapshot = Snapshot {
        default_model: Some("proxy/org/model".into()),
        default_model_source: "configuration".into(),
        ..Default::default()
    };
    let mut ui = Ui::new(snapshot);
    assert!(ui.command("/model default".into()).unwrap().is_none());
    assert!(ui.message.contains("proxy/org/model"));
    assert!(ui.message.contains("configuration"));
    assert!(
        matches!(ui.command("/model default other/org/model".into()).unwrap(),
        Some(Command::SetDefaultModel(model)) if model == "other/org/model")
    );
    assert!(
        ui.command("/model default first/model extra".into())
            .is_err()
    );
    assert!(ui.command("/model".into()).is_err());
    assert!(ui.snapshot.tasks.is_empty());
    assert!(ui.snapshot.runs.is_empty());
}
