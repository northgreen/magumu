//! 选择图、撤权、候选发布及恢复的独立确定性回归。
use super::*;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]
    #[test]
    fn disabled_group_survives_inactive_state_and_filters_direct_tools(
        name in "user[.][a-z]{1,12}",
    ) {
        let directory = Directory::new(&[definition(
            &name, vec![Member::Tool("fs.read".into())],
        )]).unwrap();
        let mut role = role(&[], &["fs.read", "fs.list"]);
        role.disabled_capabilities.push(name.clone());
        for active in [true, false] {
            {
                let mut state = directory.0.borrow_mut();
                let entry = state.entries.get_mut(&name).unwrap();
                entry.approved = active;
                entry.live = active;
            }
            let selection = directory.resolve(&role).unwrap();
            prop_assert!(!selection.contains("fs.read"));
            prop_assert!(selection.contains("fs.list"));
        }
    }
}

fn definition(name: &str, members: Vec<Member>) -> Definition {
    Definition {
        name: name.into(),
        description: "测试能力".into(),
        members,
    }
}
fn role(groups: &[&str], tools: &[&str]) -> Role {
    let mut role = crate::AgentSettings::demo().roles[1].clone();
    role.capabilities = groups.iter().map(|name| (*name).into()).collect();
    role.tools = tools.iter().map(|name| (*name).into()).collect();
    role
}
#[test]
fn nested_mixed_selection_preserves_order_and_all_sources() {
    let directory = Directory::new(&[
        definition("user.inner", vec![Member::Tool("fs.read".into())]),
        definition(
            "user.outer",
            vec![
                Member::Capability("user.inner".into()),
                Member::Tool("fs.patch".into()),
                Member::Capability("builtin.read".into()),
            ],
        ),
    ])
    .unwrap();
    let role = role(&["user.outer"], &["fs.read"]);
    let selection = directory.resolve(&role).unwrap();
    assert_eq!(
        selection.names(),
        ["fs.read", "fs.patch", "fs.list", "fs.search"]
    );
    assert_eq!(selection.tools[0].sources.len(), 3);
    assert!(selection.tools[0].sources[0].is_empty());
    assert!(!role.allows(&selection, "fs.patch", &crate::Permission::Write));
    assert_eq!(selection, directory.resolve(&role).unwrap());
}
#[test]
fn unknown_cycle_depth_conflict_and_reserved_namespace_fail() {
    assert!(
        serde_json::from_value::<Member>(serde_json::json!({
            "kind": "tool", "name": "fs.read", "hidden": true,
        }))
        .is_err()
    );
    assert!(
        Directory::new(&[definition(
            "user.a",
            vec![Member::Capability("missing".into()),]
        )])
        .is_err()
    );
    assert!(
        Directory::new(&[definition(
            "user.a",
            vec![Member::Capability("user.a".into()),]
        )])
        .is_err()
    );
    let chain = (0..18)
        .map(|index| {
            definition(
                &format!("user.{index}"),
                if index == 17 {
                    vec![]
                } else {
                    vec![Member::Capability(format!("user.{}", index + 1))]
                },
            )
        })
        .collect::<Vec<_>>();
    assert!(Directory::new(&chain).is_err());
    assert!(Directory::new(&[definition("builtin.read", vec![])]).is_err());
    assert!(validate_config(&[], &[], &[role(&["misspelled"], &[])]).is_err());
}
#[test]
fn external_identity_is_explicit_and_never_grants_members() {
    let role = role(&["mcp.server"], &["fs.read"]);
    assert!(validate_config(&[], &[], std::slice::from_ref(&role)).is_err());
    validate_config(&[], &["mcp.server".into()], std::slice::from_ref(&role))
        .unwrap();
    let directory =
        Directory::with_external(&[], &["mcp.server".into()]).unwrap();
    assert_eq!(directory.resolve(&role).unwrap().names(), ["fs.read"]);
}
#[test]
fn frozen_sources_reject_revisions_even_when_names_match() {
    let directory = Directory::new(&[]).unwrap();
    let role = role(&["builtin.read"], &[]);
    let frozen = directory.resolve(&role).unwrap();
    directory
        .0
        .borrow_mut()
        .entries
        .get_mut("builtin.read")
        .unwrap()
        .revision += 1;
    let live = directory.resolve(&role).unwrap();
    assert!(!live.retains(&frozen, "fs.read"));
    assert_eq!(live.names(), frozen.names());
    assert_ne!(live, frozen);
    let frozen = live;
    directory
        .0
        .borrow_mut()
        .entries
        .get_mut("builtin.read")
        .unwrap()
        .instance += 1;
    assert!(
        !directory
            .resolve(&role)
            .unwrap()
            .retains(&frozen, "fs.read")
    );
}
#[test]
fn inactive_group_revokes_only_its_own_selection() {
    let directory = Directory::new(&[]).unwrap();
    directory
        .0
        .borrow_mut()
        .entries
        .get_mut("builtin.read")
        .unwrap()
        .live = false;
    let selection = directory
        .resolve(&role(&["builtin.read"], &["tools.list"]))
        .unwrap();
    assert_eq!(selection.names(), ["tools.list"]);
}
