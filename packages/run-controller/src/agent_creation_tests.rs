//! 独立创建的纯角色选择属性测试；无需文件、网络或运行时。
use super::*;
use crate::config::AgentSettings;
use composition_compat::path::PathValue;
use proptest::prelude::*;

fn fixture(tools: Vec<String>) -> (Role, capability::Directory) {
    let config = AgentSettings::demo();
    let mut parent = config
        .roles
        .into_iter()
        .find(|role| matches!(role.name.as_str(), "implementer" | "reviewer"))
        .expect("演示配置提供角色模板");
    parent.name = "parent".into();
    parent.system_prompt = "父角色".into();
    parent.system_prompt_file = None;
    parent.tools = tools;
    parent.capabilities.clear();
    parent.disabled_tools.clear();
    parent.disabled_capabilities.clear();
    parent.permissions.clear();
    parent.manage = true;
    parent.write = false;
    parent.execute = false;
    parent.confirm_write = true;
    parent.validate().unwrap();
    let directory = capability::Directory::with_external(&[], &[]).unwrap();
    directory.resolve(&parent).unwrap();
    (parent, directory)
}

fn toolset(mask: u8) -> Vec<String> {
    ["agent.send", "group.read"]
        .into_iter()
        .enumerate()
        .filter(|(index, _)| mask & (1 << index) != 0)
        .map(|(_, name)| name.to_owned())
        .collect()
}

fn dedicated(name: &str, prompt: &str, tools: Vec<String>) -> RoleChoice {
    RoleChoice::Dedicated {
        name: name.into(),
        system_prompt: prompt.into(),
        tools,
        capabilities: vec![],
        write: false,
        execute: false,
        manage: false,
        confirm_write: true,
    }
}

fn request(name: &str, role: RoleChoice) -> CreateAgentRequest {
    CreateAgentRequest {
        name: name.into(),
        role,
        model: String::new(),
        workspace: PathValue::Windows {
            units: vec![0xd800, 0, 0xffff],
        },
    }
}

fn permission_denied(result: &Result<(Role, bool)>) -> bool {
    matches!(result, Err(Error::PermissionDenied(message))
        if message.starts_with("agent.create: "))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn dedicated_subset_preserves_all_sources(
        name in "[a-z][a-z0-9_]{0,31}",
        prompt in "[任意提示abc0-9 ]{1,128}",
        mask in 0_u8..4,
        child_mask in 0_u8..4,
    ) {
        let (parent, directory) = fixture(toolset(mask));
        let roles = BTreeMap::from([(parent.name.clone(), parent.clone())]);
        let before_roles = roles.clone();
        let before_parent = parent.clone();
        let before_selection = directory.resolve(&parent).unwrap();
        let prompt = format!("任务{prompt}");
        let role_name = format!("dedicated_{name}");
        let tools = toolset(mask & child_mask);
        let req = request(&name, dedicated(&role_name, &prompt, tools.clone()));
        let before_request = serde_json::to_value(&req).unwrap();
        let (role, created) = selected_role(
            &req, &roles, &parent, &directory,
        ).unwrap();
        prop_assert!(created, "应返回新角色标记");
        prop_assert_eq!(&role.name, &role_name);
        prop_assert_eq!(&role.system_prompt, &prompt);
        prop_assert_eq!(&role.tools, &tools);
        prop_assert!(role.system_prompt_file.is_none(), "仅使用内联提示词");
        prop_assert!(role.permissions.is_empty(), "字段规则由父域实时约束");
        prop_assert!(role.disabled_tools.is_empty(), "新角色禁用工具为空");
        prop_assert!(role.disabled_capabilities.is_empty(), "禁用组为空");
        prop_assert_eq!(&roles, &before_roles);
        prop_assert_eq!(&parent, &before_parent);
        prop_assert_eq!(&directory.resolve(&parent).unwrap(), &before_selection);
        prop_assert_eq!(&serde_json::to_value(&req).unwrap(), &before_request);
    }

    #[test]
    fn escalation_is_typed_and_preserves_sources(
        name in "[a-z][a-z0-9_]{0,31}",
        prompt in "[任意提示abc0-9]{1,128}",
        mask in 0_u8..4,
    ) {
        let (parent, directory) = fixture(toolset(mask));
        let roles = BTreeMap::from([(parent.name.clone(), parent.clone())]);
        let before = roles.clone();
        let selection = directory.resolve(&parent).unwrap();
        for escalation in 0..5 {
            let mut choice = dedicated(&name, &prompt, vec![]);
            if let RoleChoice::Dedicated {
                tools, capabilities, write, execute, confirm_write, ..
            } = &mut choice {
                match escalation {
                    0 => tools.push("group.manage".into()),
                    1 => *write = true,
                    2 => *execute = true,
                    3 => *confirm_write = false,
                    _ => capabilities.push("builtin.collaboration".into()),
                }
            }
            let req = request(&name, choice);
            let result = selected_role(&req, &roles, &parent, &directory);
            prop_assert!(permission_denied(&result), "越权须返回权限拒绝");
            prop_assert_eq!(&roles, &before);
            prop_assert_eq!(&directory.resolve(&parent).unwrap(), &selection);
        }
        let mut unmanaged = parent.clone();
        unmanaged.manage = false;
        let req = request(&name, dedicated(&name, &prompt, vec![]));
        let result = selected_role(&req, &roles, &unmanaged, &directory);
        prop_assert!(permission_denied(&result), "父 manage 关闭时拒绝创建");
    }

    #[test]
    fn existing_role_is_rechecked_and_conflicts_preserve_old_role(
        name in "[a-z][a-z0-9_]{0,31}",
        prompt in "[任意提示abc0-9]{1,128}",
        mask in 0_u8..4,
    ) {
        let (parent, directory) = fixture(toolset(mask));
        let mut existing = parent.clone();
        existing.name = name.clone();
        existing.system_prompt = prompt.clone();
        let mut roles = BTreeMap::from([(name.clone(), existing.clone())]);
        let req = request(&name, RoleChoice::Existing { name: name.clone() });
        let (role, created) = selected_role(
            &req, &roles, &parent, &directory,
        ).unwrap();
        prop_assert!(!created, "已有角色应保留身份");
        prop_assert_eq!(&role, &existing);
        let dedicated_req = request(&name, dedicated(&name, &prompt, vec![]));
        let result = selected_role(&dedicated_req, &roles, &parent, &directory);
        prop_assert!(matches!(result, Err(Error::InvalidArguments(_))),
            "专属名称冲突应拒绝");
        prop_assert_eq!(roles.get(&name), Some(&existing));
        for escalation in 0..4 {
            let mut changed = existing.clone();
            match escalation {
                0 => changed.tools.push("group.manage".into()),
                1 => changed.write = true,
                2 => changed.execute = true,
                _ => changed.confirm_write = false,
            }
            roles.insert(name.clone(), changed);
            let before = roles.clone();
            let result = selected_role(&req, &roles, &parent, &directory);
            prop_assert!(permission_denied(&result), "已有角色同样须复核");
            prop_assert_eq!(&roles, &before);
        }
        let mut unmanaged = parent.clone();
        unmanaged.manage = false;
        let result = selected_role(&req, &roles, &unmanaged, &directory);
        prop_assert!(permission_denied(&result), "复用角色也需管理授权");
        roles.clear();
        let result = selected_role(&req, &roles, &parent, &directory);
        prop_assert!(matches!(result, Err(Error::Unknown(_))),
            "缺少已有角色须明确报错");
    }

    #[test]
    fn names_and_prompt_limits_are_checked(
        name in "[a-z][a-z0-9_]{0,31}",
        prompt in "[任意提示abc0-9]{1,64}",
        control in prop::sample::select(vec!['\0', '\n', '\r', '\u{7f}']),
        extra in 1_usize..65,
    ) {
        let (parent, directory) = fixture(toolset(3));
        let roles = BTreeMap::new();
        for bad in [String::new(), " ".into(), format!("{name}{control}"),
            "a".repeat(128 + extra)] {
            let req = request(&bad, dedicated(&name, &prompt, vec![]));
            prop_assert!(selected_role(&req, &roles, &parent, &directory)
                .is_err(), "非法 Agent 名称须拒绝");
        }
        for bad in [String::new(), " ".into(), format!("{name}{control}")] {
            let req = request(&name, dedicated(&bad, &prompt, vec![]));
            prop_assert!(selected_role(&req, &roles, &parent, &directory)
                .is_err(), "非法角色名称须拒绝");
        }
        for bad in [String::new(), " \n ".into(),
            "a".repeat(2 * 1024 * 1024 + extra)] {
            let req = request(&name, dedicated(&name, &bad, vec![]));
            prop_assert!(selected_role(&req, &roles, &parent, &directory)
                .is_err(), "非法内联提示词须拒绝");
        }
        let req = request(&"a".repeat(128),
            dedicated(&name, &"a".repeat(2 * 1024 * 1024), vec![]));
        prop_assert!(selected_role(&req, &roles, &parent, &directory)
            .is_ok(), "名称和提示词上限应接受");
        prop_assert!(roles.is_empty(), "验证始终保持原角色表");
    }

    #[test]
    fn json_rejects_caller_and_prompt_source_fields(
        name in "[a-z][a-z0-9_]{0,31}",
        prompt in "[任意提示abc0-9]{1,64}",
        bytes in prop::collection::vec(any::<u8>(), 0..32),
        units in prop::collection::vec(any::<u16>(), 0..32),
    ) {
        let mut req = request(&name, dedicated(&name, &prompt, vec![]));
        for workspace in [
            PathValue::Unix { bytes: composition_compat::Bytes(bytes) },
            PathValue::Windows { units },
        ] {
            req.workspace = workspace;
            let json = serde_json::to_value(&req).unwrap();
            let decoded: CreateAgentRequest =
                serde_json::from_value(json.clone()).unwrap();
            prop_assert_eq!(&decoded.workspace, &req.workspace);
            for field in ["from", "principal", "caller",
                "system_prompt_file"] {
                let mut bad = json.clone();
                bad[field] = serde_json::Value::String(name.clone());
                prop_assert!(serde_json::from_value::<CreateAgentRequest>(bad)
                    .is_err(), "请求额外来源字段须拒绝");
                let mut bad = json.clone();
                bad["role"]["value"][field] =
                    serde_json::Value::String(prompt.clone());
                prop_assert!(serde_json::from_value::<CreateAgentRequest>(bad)
                    .is_err(), "专属角色额外来源字段须拒绝");
            }
            let mut existing = json.clone();
            existing["role"] = serde_json::json!({
                "kind": "Existing", "value": { "name": name.clone() },
            });
            prop_assert!(serde_json::from_value::<CreateAgentRequest>(
                existing.clone()).is_ok(), "已有角色语法应接受");
            for field in ["from", "principal", "caller"] {
                let mut bad = existing.clone();
                bad["role"]["value"][field] = serde_json::json!(name);
                prop_assert!(serde_json::from_value::<CreateAgentRequest>(bad)
                    .is_err(), "已有角色来源字段须拒绝");
            }
        }
    }
}
