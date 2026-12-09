//! 生成稀疏声明，通过真实 resolver 和 Actor 投影核对字段来源。
use super::*;
use composition_compat::ComponentValue;
use proptest::prelude::*;
use serde_json::json;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn trace_matches_resolution_and_preserves_state(
        replace in any::<bool>(),
        clear in any::<bool>(),
        write in any::<bool>(),
        omitted in any::<bool>(),
        suffix in "[a-z]{1,8}",
    ) {
        tokio::runtime::Builder::new_current_thread().enable_all().build()
            .unwrap().block_on(tokio::task::LocalSet::new().run_until(
                scenario(replace, clear, write, omitted, suffix),
            ));
    }
}

async fn scenario(
    replace: bool,
    clear: bool,
    write: bool,
    omitted: bool,
    suffix: String,
) {
    let root = tempfile::tempdir().unwrap();
    let (mut engine, _, _registrations) =
        crate::approval::regressions::fixture(root.path());
    let tool = format!("custom.{suffix}");
    let base_rule = json!({"id":"shared", "tool":tool, "effect":"allow"});
    let next_rule = json!({"id":"shared", "tool":tool, "effect":"deny"});
    let mut child = json!({
        "name":"child", "extends":"base",
        "mode":if replace { "replace" } else { "merge" },
        "system_prompt":"child prompt", "write":write,
        "permissions":[next_rule], "disabled_tools":[tool],
    });
    if !omitted {
        child["tools"] = if clear { json!([]) } else { json!([tool]) };
        child["capabilities"] = child["tools"].clone();
    }
    let values = json!([
        {"name":"base", "system_prompt":"base prompt", "write":true,
         "tools":[tool], "capabilities":[tool], "permissions":[base_rule]},
        child,
    ]);
    let mut document = serde_json::to_value(AgentSettings::demo()).unwrap();
    document["roles"] = values.clone();
    engine.config = serde_json::from_value(document).unwrap();
    engine.snapshot.roles = engine
        .config
        .roles
        .iter()
        .cloned()
        .map(|role| (role.name.clone(), role))
        .collect();
    engine.snapshot.agents.get_mut(&1).unwrap().role = "child".into();
    let before = serde_json::to_value(&engine.snapshot).unwrap();
    let declarations = serde_json::to_value(&engine.config).unwrap();
    let raw: Vec<RawRole> = serde_json::from_value(values).unwrap();
    let resolved = roles::resolve(&raw).unwrap();
    let all = engine
        .inspect_roles(RoleInspectionRequest {
            agent: 1,
            mode: RoleInspectionMode::All,
        })
        .unwrap();
    let all = RoleInspection::from_value(all.into_value().unwrap()).unwrap();
    assert_eq!(all.revision, engine.snapshot.sequence);
    assert_eq!(all.roles.len(), 3);
    for resolved in resolved {
        let entry = all
            .roles
            .iter()
            .find(|role| role.name == resolved.role.name)
            .unwrap();
        assert_eq!(entry.effective, resolved.role);
        assert_eq!(entry.lineage, resolved.lineage);
    }
    for entry in &all.roles {
        check_sources(entry, &all.roles);
    }
    let child = all.roles.iter().find(|role| role.name == "child").unwrap();
    assert_eq!(child.effective.write, write);
    assert_eq!(
        child
            .declaration
            .iter()
            .find(|field| field.field == "write")
            .unwrap()
            .value,
        Some(Data::Bool(write))
    );
    assert_eq!(
        child.effective.permissions[0].effect,
        permission::Effect::Deny
    );
    assert!(child.sources.iter().any(|source| {
        source.field == "permissions"
            && source.item.as_deref() == Some("shared")
            && source.role == "child"
    }));
    if replace {
        assert!(child.sources.iter().all(|source| source.role == "child"));
    }
    let tools = child
        .declaration
        .iter()
        .find(|field| field.field == "tools")
        .unwrap();
    assert_eq!(tools.value.is_none(), omitted);
    if clear && !omitted {
        assert_eq!(tools.value, Some(Data::List(vec![])));
        assert!(child.effective.tools.is_empty());
        assert!(child.changes.iter().any(|change| {
            change.field == "tools" && change.operation == "clear"
        }));
    }
    let object = all.roles.iter().find(|role| role.builtin).unwrap();
    assert_eq!(object.parent, None);
    assert_eq!(object.effective, roles::root_role());
    let current = engine
        .inspect_roles(RoleInspectionRequest {
            agent: 1,
            mode: RoleInspectionMode::default(),
        })
        .unwrap();
    assert_eq!(current.roots, ["child"]);
    assert_eq!(current.roles.len(), 3);
    assert_eq!(before, serde_json::to_value(&engine.snapshot).unwrap());
    assert_eq!(declarations, serde_json::to_value(&engine.config).unwrap());
    engine.client.application().shutdown().await.unwrap();
}

fn check_sources(entry: &InspectedRole, entries: &[InspectedRole]) {
    let mut value = serde_json::to_value(&entry.effective).unwrap();
    for field in ["disabled_tools", "disabled_capabilities"] {
        if value.get(field).is_none() {
            value[field] = json!([]);
        }
    }
    check_source_identities(entry, &value);
    for (field, effective) in value.as_object().unwrap() {
        let source = entry
            .sources
            .iter()
            .find(|source| source.field == *field && source.item.is_none());
        assert!(source.is_some(), "{field}");
        let Some(items) = effective.as_array() else {
            let source = source.unwrap();
            let owner = entries
                .iter()
                .find(|role| role.name == source.role)
                .unwrap();
            let original = serde_json::to_value(&owner.effective).unwrap();
            assert_eq!(effective, &original[field]);
            continue;
        };
        for item in items {
            let id = item.as_str().or_else(|| item["id"].as_str()).unwrap();
            let source = entry
                .sources
                .iter()
                .find(|source| {
                    source.field == *field && source.item.as_deref() == Some(id)
                })
                .unwrap();
            let owner = entries
                .iter()
                .find(|role| role.name == source.role)
                .unwrap();
            let declaration = owner
                .declaration
                .iter()
                .find(|decl| decl.field == *field)
                .unwrap();
            let data = declaration.value.clone().unwrap().into_json().unwrap();
            let values = data.as_array().unwrap();
            let declared = values
                .iter()
                .find(|value| {
                    value.as_str().or_else(|| value["id"].as_str()) == Some(id)
                })
                .expect("来源声明必须包含同一成员身份");
            if field == "permissions" {
                // 稀疏 Rule 的 condition 缺省由真实类型补齐为 None。
                let declared: permission::Rule =
                    serde_json::from_value(declared.clone()).unwrap();
                let effective: permission::Rule =
                    serde_json::from_value(item.clone()).unwrap();
                assert_eq!(declared, effective, "{}[{id}]", entry.name);
            } else {
                assert_eq!(declared, item, "{}.{field}[{id}]", entry.name);
            }
        }
    }
    for source in entry.sources.iter().filter(|source| source.item.is_some()) {
        let id = source.item.as_deref().unwrap();
        assert!(value[&source.field].as_array().unwrap().iter().any(|item| {
            item.as_str().or_else(|| item["id"].as_str()) == Some(id)
        }));
    }
}

fn check_source_identities(entry: &InspectedRole, value: &Value) {
    let mut expected = std::collections::BTreeSet::new();
    for (field, value) in value.as_object().unwrap() {
        expected.insert((field.clone(), None));
        if let Some(items) = value.as_array() {
            for item in items {
                let id = item.as_str().or_else(|| item["id"].as_str()).unwrap();
                expected.insert((field.clone(), Some(id.to_owned())));
            }
        }
    }
    let mut actual = std::collections::BTreeSet::new();
    for source in &entry.sources {
        assert!(
            actual.insert((source.field.clone(), source.item.clone())),
            "来源身份重复：{}.{} {:?}",
            entry.name,
            source.field,
            source.item
        );
    }
    assert_eq!(actual, expected, "{}来源须完整且无残留", entry.name);
}

#[tokio::test]
async fn sparse_rule_condition_matches_effective_none() {
    tokio::task::LocalSet::new()
        .run_until(scenario(false, false, false, false, "a".into()))
        .await;
}

#[tokio::test]
async fn loaded_prompt_and_programmatic_edits_remain_current() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            let missing = root.path().join("never-created-prompt.md");
            let mut document =
                serde_json::to_value(AgentSettings::demo()).unwrap();
            document["roles"] = json!([
                {"name":"base", "system_prompt_file":missing},
                {"name":"child", "extends":"base"},
            ]);
            engine.config = serde_json::from_value(document).unwrap();
            for role in &mut engine.config.roles {
                role.system_prompt = "startup frozen body".into();
            }
            engine.snapshot.roles = engine
                .config
                .roles
                .iter()
                .cloned()
                .map(|role| (role.name.clone(), role))
                .collect();
            engine.snapshot.agents.get_mut(&1).unwrap().role = "child".into();
            let read = |engine: &Engine| {
                engine
                    .inspect_roles(RoleInspectionRequest {
                        agent: 1,
                        mode: RoleInspectionMode::Current,
                    })
                    .unwrap()
            };
            let report = read(&engine);
            let child = report
                .roles
                .iter()
                .find(|role| role.name == "child")
                .unwrap();
            assert_eq!(child.effective.system_prompt, "startup frozen body");
            assert!(child.sources.iter().any(|source| {
                source.field == "system_prompt" && source.role == "base"
            }));
            assert!(!missing.exists());
            engine
                .config
                .patch_role_prompt("base", "edited body".into())
                .unwrap();
            engine.snapshot.roles = engine
                .config
                .roles
                .iter()
                .cloned()
                .map(|role| (role.name.clone(), role))
                .collect();
            let report = read(&engine);
            assert_eq!(
                report
                    .roles
                    .iter()
                    .find(|role| role.name == "child")
                    .unwrap()
                    .effective
                    .system_prompt,
                "edited body"
            );
            let mut base = engine
                .config
                .roles
                .iter()
                .find(|role| role.name == "base")
                .unwrap()
                .clone();
            base.tools = vec!["edited.tool".into()];
            engine.config.replace_role(base).unwrap();
            engine.snapshot.roles = engine
                .config
                .roles
                .iter()
                .cloned()
                .map(|role| (role.name.clone(), role))
                .collect();
            let report = read(&engine);
            let base = report
                .roles
                .iter()
                .find(|role| role.name == "base")
                .unwrap();
            assert_eq!(base.mode, "replace");
            let child = report
                .roles
                .iter()
                .find(|role| role.name == "child")
                .unwrap();
            assert_eq!(child.effective.tools, ["edited.tool"]);
            assert!(child.sources.iter().any(|source| {
                source.field == "tools"
                    && source.item.as_deref() == Some("edited.tool")
                    && source.role == "base"
            }));
            engine.client.application().shutdown().await.unwrap();
        })
        .await;
}
