//! 验证投影只暴露已授动作，并还原字段策略消费的参数。
use super::*;
use crate::Permission;
use proptest::prelude::*;

fn agent_spec() -> ToolSpec {
    ToolSpec {
        name: "agent.send".into(),
        description: "发送邮件".into(),
        input: json!({
            "type": "object",
            "properties": {
                "to": {"type": "integer"},
                "text": {"type": "string"},
                "reply_to": {"type": "integer"}
            },
            "required": ["to", "text"],
            "additionalProperties": false
        }),
        output: json!({"type": "object"}),
        generation: 0,
        permission: Permission::Read,
        parallel: true,
        default_policy: None,
    }
}

proptest! {
    #[test]
    fn agent_only_projection_keeps_target_boundary(
        id in 1_u64..u64::MAX,
        text in ".{0,200}",
        reply in proptest::option::of(1_u64..u64::MAX),
    ) {
        let specs = vec![agent_spec()];
        let projected = project(&specs);
        prop_assert_eq!(projected.len(), 1);
        let send = &projected[0];
        prop_assert_eq!(&send.name, "send");
        let branches = send.input["oneOf"].as_array().unwrap();
        prop_assert_eq!(branches.len(), 1);
        prop_assert_eq!(
            &branches[0]["properties"]["target"]["properties"]
                ["kind"]["const"],
            &json!("Agent")
        );
        let mut arguments = json!({
            "target": {
                "kind": "Agent",
                "id": id
            },
            "text": text
        });
        let mut expected = json!({
            "to": id,
            "text": text
        });
        if let Some(reply) = reply {
            arguments["reply_to"] = json!(reply);
            expected["reply_to"] = json!(reply);
        }
        let decoded = decode(&specs, "send", &arguments).unwrap();
        prop_assert_eq!(decoded.tool, "agent.send");
        prop_assert_eq!(decoded.arguments, expected);
        for kind in ["User", "Group"] {
            let rejected = decode(&specs, "send", &json!({
                "target": {
                    "kind": kind,
                    "id": id
                },
                "text": text
            }));
            prop_assert!(rejected.is_err());
        }
        prop_assert_eq!(specs[0].name.as_str(), "agent.send");
    }

    #[test]
    fn user_question_preserves_legacy_policy_field(text in ".{0,200}") {
        let mut spec = agent_spec();
        spec.name = "agent.ask".into();
        spec.input = json!({
            "type": "object",
            "properties": {"question": {"type": "string"}},
            "required": ["question"],
            "additionalProperties": false
        });
        let decoded = decode(&[spec], "send", &json!({
            "target": {"kind": "User"},
            "text": text
        })).unwrap();
        prop_assert_eq!(decoded.tool, "agent.ask");
        prop_assert_eq!(decoded.arguments, json!({"question": text}));
    }
}
