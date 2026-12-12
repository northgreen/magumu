//! 使用真实内置动作 Schema 校验投影、附件引用和群控制边界。
use super::policy::special_specs;
use crate::schema::validate;
use magumu_tools_provider::object::{decode, project};
use proptest::prelude::*;
use serde_json::json;

proptest! {
    #[test]
    fn group_post_preserves_payload_and_control_boundary(
        group in 1_u64..u64::MAX,
        agent in 1_u64..u64::MAX,
        message in 1_u64..u64::MAX,
        text in ".{0,200}",
        source in ".{0,100}",
        digest in any::<u64>(),
        width in 1_u32..1024,
        height in 1_u32..1024,
        bytes in 1_u64..1_000_000,
    ) {
        let original = special_specs()
            .into_iter()
            .find(|spec| spec.name == "group.send")
            .unwrap();
        let actions = vec![original.clone()];
        let projected = project(&actions);
        prop_assert_eq!(projected.len(), 2);
        prop_assert_eq!(project(&projected), projected.clone());
        let send = projected
            .iter()
            .find(|spec| spec.name == "send")
            .unwrap();
        let controls = projected
            .iter()
            .find(|spec| spec.name == "group.send")
            .unwrap();
        let body = json!({
            "group": group,
            "text": text,
            "blocks": [{
                "type": "image",
                "image": {
                    "digest": format!("{digest:016x}").repeat(4),
                    "mime": "image/png",
                    "width": width,
                    "height": height,
                    "bytes": bytes,
                    "source": source
                }
            }],
            "mentions": [{
                "kind": "Agent",
                "value": {"agent": agent}
            }],
            "reply_to": message
        });
        let post = json!({
            "kind": "Post",
            "value": body
        });
        let mut arguments = body.clone();
        arguments.as_object_mut().unwrap().remove("group");
        arguments["target"] = json!({
            "kind": "Group",
            "id": group
        });
        prop_assert!(validate(&send.input, &arguments).is_ok());
        let decoded = decode(&actions, "send", &arguments).unwrap();
        prop_assert_eq!(decoded.tool, "group.send");
        prop_assert_eq!(&decoded.arguments, &post);
        prop_assert!(validate(&original.input, &decoded.arguments).is_ok());
        prop_assert!(validate(&controls.input, &post).is_err());
        for control in [
            json!({
                "kind": "Acknowledge",
                "value": {
                    "group": group,
                    "message": message
                }
            }),
            json!({
                "kind": "Route",
                "value": {
                    "group": group,
                    "message": message,
                    "revision": 0,
                    "routing_revision": 0,
                    "mentions": []
                }
            }),
        ] {
            prop_assert!(validate(&controls.input, &control).is_ok());
            let unchanged = decode(&actions, "group.send", &control).unwrap();
            prop_assert_eq!(unchanged.arguments, control.clone());
            let mut invalid = control;
            invalid["target"] = json!({
                "kind": "Group",
                "id": group
            });
            prop_assert!(validate(&send.input, &invalid).is_err());
        }
    }

    #[test]
    fn projection_is_idempotent_for_each_authorized_target(mask in 1_u8..8) {
        let names = ["agent.ask", "agent.send", "group.send"];
        let actions = special_specs()
            .into_iter()
            .filter(|spec| {
                names.iter().enumerate().any(|(index, name)| {
                    spec.name == *name && mask & (1 << index) != 0
                })
            })
            .collect::<Vec<_>>();
        let projected = project(&actions);
        prop_assert_eq!(project(&projected), projected.clone());
        let send = projected
            .iter()
            .find(|spec| spec.name == "send")
            .unwrap();
        prop_assert_eq!(
            send.input["oneOf"].as_array().unwrap().len(),
            mask.count_ones() as usize
        );
        prop_assert_eq!(
            projected.iter().filter(|spec| spec.name == "send").count(),
            1
        );
    }
}
