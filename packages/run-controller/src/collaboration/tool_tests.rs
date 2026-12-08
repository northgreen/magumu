//! 群动作的真实工具Schema与类型解码一致性。
use super::*;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]
    #[test]
    fn declared_actions_match_actual_tool_validation(
        id in 1u64..1_000_000, name in "[a-z]{1,24}",
    ) {
        let actions = [
            ("group.manage", json!({"kind": "Rename", "value": {
                "group": id, "revision": 0, "name": name
            }})),
            ("group.send", json!({"kind": "Route", "value": {
                "group": id, "message": id, "revision": 0, "routing_revision": 0,
                "mentions": [{"kind": "Agent", "value": {"agent": id}}]
            }})),
            ("group.manage", json!({"kind": "SetAutomaticRoles", "value": {
                "group": id, "revision": 0,
                "rules": [{"role": name, "interests": [name]}]
            }})),
            ("group.manage", json!({"kind": "CreateTask", "value": {
                "group": id, "source": id, "title": name,
                "acceptance": name, "budget": {}, "dependencies": [],
                "assignee": id, "reviewer": null, "start": false
            }})),
            ("group.manage", json!({"kind": "ControlTask", "value": {
                "group": id, "task": id, "revision": 0,
                "operation": {"kind": "Start"}
            }})),
            ("group.read", json!({"kind": "Read", "value": {
                "group": id, "after": null, "limit": 20
            }})),
            ("group.send", json!({"kind": "Post", "value": {
                "group": id, "text": name, "blocks": [],
                "mentions": [{"kind": "Agent", "value": {"agent": id}}],
                "reply_to": null
            }})),
            ("group.send", json!({"kind": "Acknowledge", "value": {
                "group": id, "message": id
            }})),
            ("group.manage", json!({"kind": "Create", "value": {
                "name": name, "coordinator": id, "members": [id],
                "budget": {"max_hops": 8, "max_deliveries": 64}
            }})),
            ("group.manage", json!({"kind": "Retry", "value": {
                "group": id, "message": id, "agent": id
            }})),
        ];
        let specs = specs();
        for (name, args) in actions {
            let spec = specs.iter().find(|spec| spec.name == name).unwrap();
            let validation = crate::schema::validate(&spec.input, &args);
            prop_assert!(validation.is_ok(),
                "合法动作须经过实际工具Schema：{validation:?}, {args}");
            prop_assert!(parse(name, args.clone()).is_ok());
            let mut bad = args;
            bad["caller"] = json!(id);
            prop_assert!(crate::schema::validate(&spec.input, &bad).is_err());
            prop_assert!(parse(name, bad).is_err());
        }
    }

    #[test]
    fn rename_requires_management_tool_and_strict_fields(
        id in 1u64..1_000_000, name in "[a-z]{1,128}",
    ) {
        let args = json!({"kind": "Rename", "value": {
            "group": id, "revision": 0, "name": name
        }});
        for tool in ["group.read", "group.send"] {
            prop_assert!(matches!(parse(tool, args.clone()), Err(Error::PermissionDenied(_))));
        }
        let mut spoofed = args.clone();
        spoofed["value"]["principal"] = json!({"kind": "User"});
        prop_assert!(matches!(parse("group.manage", spoofed), Err(Error::InvalidArguments(_))));
        let mut missing = args;
        missing["value"].as_object_mut().unwrap().remove("revision");
        prop_assert!(matches!(parse("group.manage", missing), Err(Error::InvalidArguments(_))));
    }
}
