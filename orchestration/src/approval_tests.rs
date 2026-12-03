//! 自动批准策略回归：精确名称/参数边界、局部覆盖及旧快照默认手动
use crate::approval::*;
use crate::*;
#[test]
fn regex_uses_json_boundaries_and_exact_tool_and_explicit_agent_off_overrides_workspace_yolo()
 {
    let pattern = r#"^\{"args":\["--version"\],"program":"cargo"\}$"#;
    let mut policy = ApprovalPolicy::default();
    policy.workspace.rules.push(ApprovalRule {
        id: 1,
        tool: "process.exec".into(),
        pattern: pattern.into(),
    });
    let matcher =
        ApprovalMatcher::compile(&policy, &Default::default()).unwrap();
    assert!(
        matcher
            .source(
                &policy,
                2,
                "process.exec",
                &serde_json::json!({"program":"cargo","args":["--version"]})
            )
            .is_some()
    );
    for args in [
        serde_json::json!({"program":"cargo","args":["--version","danger"]}),
        serde_json::json!({"program":"sh","args":["-c","cargo --version"]}),
        serde_json::json!({"program":"cargo","args":["--version;echo x"]}),
    ] {
        assert!(matcher.source(&policy, 2, "process.exec", &args).is_none());
    }
    assert!(
        matcher
            .source(
                &policy,
                2,
                "process.exec.extra",
                &serde_json::json!({"program":"cargo","args":["--version"]})
            )
            .is_none()
    );
    policy.workspace.yolo = Some(true);
    policy.agents.insert(
        2,
        ApprovalSettings {
            permissions: vec![],
            yolo: Some(false),
            rules: vec![],
        },
    );
    assert!(!policy.yolo(2));
    assert!(policy.yolo(3));
    assert!(
        matcher
            .source(
                &policy,
                2,
                "process.exec",
                &serde_json::json!({"program":"rm","args":[]})
            )
            .is_none()
    );
}
#[test]
fn older_snapshots_default_to_manual_and_invalid_or_oversize_rules_fail_closed()
{
    let snapshot: Snapshot = serde_json::from_value(
        serde_json::to_value(Snapshot::default())
            .unwrap()
            .as_object()
            .unwrap()
            .iter()
            .filter(|(key, _)| key.as_str() != "approval")
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect::<serde_json::Map<_, _>>()
            .into(),
    )
    .unwrap();
    assert!(!snapshot.approval.yolo(1));
    for (tool, pattern) in [("*", ".*"), ("fs.patch", "["), ("fs.patch", "")] {
        assert!(compile_rule(tool, pattern).is_err());
    }
    assert!(compile_rule("fs.patch", &"a".repeat(4097)).is_err());
}
