//! 生成角色、组、授权和 ceiling，检查与真实工具过滤一致。
use super::*;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn tool_inspection_matches_role_groups_authority_and_ceiling(
        write in any::<bool>(),
        ceiling_write in any::<bool>(),
        authority_write in any::<bool>(),
        disabled in any::<bool>(),
        group in "user[.][a-z]{1,8}",
    ) {
        tokio::runtime::Builder::new_current_thread().enable_all().build()
            .unwrap().block_on(tokio::task::LocalSet::new().run_until(
                scenario(write, ceiling_write, authority_write, disabled, group),
            ));
    }
}

async fn scenario(
    write: bool,
    ceiling_write: bool,
    authority_write: bool,
    disabled: bool,
    group: String,
) {
    let root = tempfile::tempdir().unwrap();
    let (mut engine, _, _registrations) =
        crate::approval::regressions::fixture(root.path());
    engine.capabilities = crate::capability::Directory::with_external(
        &[crate::capability::Definition {
            name: group.clone(),
            description: "属性测试组".into(),
            members: vec![crate::capability::Member::Tool("fs.patch".into())],
        }],
        &["mcp.pending".into()],
    )
    .unwrap();
    let role = engine.snapshot.roles.get_mut("implementer").unwrap();
    role.tools = vec!["fs.read".into()];
    role.capabilities = vec![group.clone(), "mcp.pending".into()];
    role.write = write;
    role.disabled_capabilities = if disabled {
        vec![group.clone()]
    } else {
        vec![]
    };
    let mut ceiling = role.clone();
    ceiling.write = ceiling_write;
    let task = engine.snapshot.tasks.get_mut(&2).unwrap();
    task.ceiling = Some(ceiling);
    task.authority = Some(if authority_write {
        vec!["fs.read".into(), "fs.patch".into()]
    } else {
        vec!["fs.read".into()]
    });
    let before = serde_json::to_value(&engine.snapshot).unwrap();
    let catalog = engine.tools.snapshot();
    let frozen = engine.capabilities.freeze_inspection().await.unwrap();
    let request = ToolInspectionRequest {
        agent: 1,
        mode: ToolInspectionMode::All,
    };
    let all = engine
        .inspect_tools(request, catalog.clone(), &frozen)
        .unwrap();
    let patch = all
        .tools
        .iter()
        .find(|tool| tool.spec.name == "fs.patch")
        .unwrap();
    assert_eq!(
        patch.enabled,
        write && ceiling_write && authority_write && !disabled
    );
    assert_eq!(all.execution, Some(2));
    assert_eq!(all.run, Some(3));
    let pending = all
        .groups
        .iter()
        .find(|entry| entry.definition.name == "mcp.pending")
        .unwrap();
    assert!(pending.pending && !pending.approved && !pending.live);
    assert!(!pending.selected);
    assert_eq!(
        all.groups
            .iter()
            .find(|entry| { entry.definition.name == group })
            .unwrap()
            .selected,
        !disabled
    );
    let enabled = engine
        .inspect_tools(
            ToolInspectionRequest {
                agent: 1,
                mode: ToolInspectionMode::Enabled,
            },
            catalog.clone(),
            &frozen,
        )
        .unwrap();
    let actual = engine
        .context_tools(
            &engine.snapshot.agents[&1],
            engine.snapshot.execution(2),
            catalog.clone(),
        )
        .unwrap();
    assert_eq!(
        enabled
            .tools
            .iter()
            .map(|tool| tool.spec.clone())
            .collect::<Vec<_>>(),
        actual
    );
    assert_eq!(
        all.tools
            .iter()
            .filter(|tool| tool.enabled)
            .map(|tool| &tool.spec.name)
            .collect::<std::collections::BTreeSet<_>>(),
        enabled
            .tools
            .iter()
            .map(|tool| &tool.spec.name)
            .collect::<std::collections::BTreeSet<_>>()
    );
    assert_eq!(before, serde_json::to_value(&engine.snapshot).unwrap());
    assert_eq!(catalog, engine.tools.snapshot());
    assert!(engine.models.is_empty());
    assert!(matches!(
        all.permissions.arguments,
        ArgumentPolicyStatus::NotEvaluated
    ));
    engine.client.application().shutdown().await.unwrap();
}
