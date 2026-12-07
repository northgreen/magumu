//! 用生成的工具定义核对模型前缀与宿主执行元数据各自的变化。
use super::*;
use proptest::prelude::*;

fn tools(seed: u64) -> Vec<ToolSpec> {
    (0..2)
        .map(|index| ToolSpec {
            default_policy: None,
            name: format!("tool_{seed:x}_{index}"),
            description: format!("generated tool {seed} {index}"),
            input: serde_json::json!({
                "type": "object",
                "description": format!("input {seed}"),
            }),
            output: serde_json::json!({"type": "object"}),
            generation: seed,
            permission: magumu_tools_provider::Permission::Read,
            parallel: true,
        })
        .collect()
}

fn project(
    builder: &AlgorithmBuilder,
    session: &Session,
    tools: &[ToolSpec],
) -> MaterializedProjection {
    builder
        .materialize(
            session,
            "可信规则",
            "runtime",
            tools,
            &crate::test_support::CountingModel,
            "test",
        )
        .unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn host_metadata_changes_preserve_sent_prefix(seed in 0..u64::MAX) {
        let (builder, mut session) = fixture();
        let mut tools = tools(seed);
        let first = project(&builder, &session, &tools);
        let epoch = first.materialization.epoch;
        let signature = first.materialization.tools_digest;
        let previous = commit(&mut session, first);

        // 相同模型定义的新注册仍有独立执行代次和策略。
        for tool in &mut tools {
            tool.generation = seed + 1;
            tool.permission = magumu_tools_provider::Permission::Write;
            tool.parallel = false;
            tool.default_policy = Some(Vec::new());
            tool.output = serde_json::json!({"type": "string"});
        }
        session.messages.push(Message::text("user", format!("next {seed}")));
        synchronize(&mut session).unwrap();
        let replay = project(&builder, &session, &tools);

        prop_assert_eq!(replay.materialization.epoch, epoch);
        prop_assert_eq!(replay.materialization.tools_digest, signature);
        prop_assert_eq!(
            replay.materialization.reason,
            MaterializationReason::PrefixReplay
        );
        prop_assert_eq!(
            serde_json::to_value(&previous[..previous.len() - 1]).unwrap(),
            serde_json::to_value(
                &replay.messages[..previous.len() - 1]
            ).unwrap()
        );
    }

    #[test]
    fn model_visible_tool_changes_rebuild_prefix(
        seed in 0..u64::MAX,
    ) {
        // 每次生成均覆盖全部变更种类，工具内容继续由属性数据驱动。
        for change in 0..6 {
            let (builder, mut session) = fixture();
            let mut tools = tools(seed);
            let first = project(&builder, &session, &tools);
            let epoch = first.materialization.epoch;
            let signature = first.materialization.tools_digest;
            commit(&mut session, first);

            match change {
                0 => tools[0].name.push_str("_new"),
                1 => tools[0].description.push_str(" updated"),
                2 => tools[0].input["description"] = "updated".into(),
                3 => tools.swap(0, 1),
                4 => { tools.pop(); }
                _ => {
                    let mut added = tools[0].clone();
                    added.name.push_str("_extra");
                    tools.push(added);
                }
            }
            let rebuilt = project(&builder, &session, &tools);

            prop_assert_eq!(rebuilt.materialization.epoch, epoch + 1);
            prop_assert_ne!(rebuilt.materialization.tools_digest, signature);
            prop_assert_eq!(
                rebuilt.materialization.reason,
                MaterializationReason::ToolsChanged
            );
        }
    }
}
