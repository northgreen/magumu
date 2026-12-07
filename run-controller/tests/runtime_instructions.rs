//! 公共规范的分层、能力目录稳定性和真实ComponentValue边界。
use composition_compat::ComponentValue;
use magumu_context::{PromptInstructionsExt, RUNTIME_RULES};
use magumu_run_controller::*;

#[test]
fn all_roles_share_identical_embedded_runtime_and_keep_their_authority() {
    let config = AgentSettings::demo();
    let before = serde_json::to_value(&config.roles).unwrap();
    let mut roles = config.roles.clone();
    let mut custom = roles[0].clone();
    custom.name = "任意自定义身份".into();
    custom.system_prompt = "CUSTOM_ROLE_ONLY".into();
    custom.system_prompt_file = Some("/frozen/config/custom.md".into());
    roles.push(custom);
    for role in &roles {
        let prompt = PromptInstructions::for_role(role);
        let system = prompt.assemble();
        assert_eq!(prompt.host.len(), 1);
        assert_eq!(prompt.host[0].text, RUNTIME_RULES);
        assert_eq!(system.matches(RUNTIME_RULES).count(), 1);
        assert!(system.starts_with(RUNTIME_RULES));
        assert!(system.contains(&role.system_prompt));
        assert!(!system.contains("generation="));
    }
    assert_eq!(serde_json::to_value(&config.roles).unwrap(), before);
    let custom_prompt = PromptInstructions::for_role(&roles[2]);
    assert_eq!(custom_prompt.role[0].source, "/frozen/config/custom.md");
}

#[test]
fn changing_effective_tools_preserves_system_and_strict_budget() {
    let session = Session {
        id: 1,
        messages: vec![Message::text("user", "验证工具目录变化")],
        summaries: vec![],
        context_tokens: 0,
        context_revision: 0,
        recovery: RecoveryState::default(),
    };
    let builder = ContextBuilder {
        limit: 32000,
        output_reserve: 1000,
        margin: 512,
    };
    let config = AgentSettings::demo();
    let prompt = PromptInstructions::for_role(&config.roles[1]);
    let tools = vec![ToolSpec {
        name: "fs.read".into(),
        description: "读取".into(),
        input: serde_json::json!({"type": "object"}),
        output: serde_json::json!({}),
        permission: Permission::Read,
        generation: 1,
        parallel: true,
        default_policy: None,
    }];
    let (before, _) = builder
        .build_instructions(
            &session,
            &prompt,
            "runtime-before",
            &[],
            &DemoModel,
        )
        .unwrap();
    let (after, tokens) = builder
        .build_instructions(
            &session,
            &prompt,
            "runtime-after",
            &tools,
            &DemoModel,
        )
        .unwrap();
    assert_eq!(before[0], after[0]);
    assert!(tokens <= builder.budget().unwrap());
    let value = prompt.clone().into_value().unwrap();
    let roundtrip = PromptInstructions::from_value(value).unwrap();
    assert_eq!(roundtrip, prompt);
}
