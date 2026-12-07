//! 完整 Role 的提示词 CAS：所有字段参与比较，冲突后原值保持。
use magumu_run_controller::*;
use proptest::prelude::*;
use serde_json::json;
use std::collections::BTreeMap;

proptest! {
    #[test]
    fn every_role_field_participates_in_prompt_cas(seed in "[a-z]{1,16}") {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(tokio::task::LocalSet::new().run_until(cas_scenario(seed)));
    }
}

async fn cas_scenario(seed: String) {
    let mut config = AgentSettings::demo();
    config.roles[0].capabilities =
        vec!["builtin.read".into(), "builtin.write".into()];
    config.roles[0].permissions = serde_json::from_value(json!([
        {
            "id": "one",
            "tool": "fs.read",
            "effect": "deny"
        },
        {
            "id": "two",
            "tool": "fs.patch",
            "effect": "deny"
        },
    ]))
    .unwrap();
    let original = config.roles[0].clone();
    let client = start(
        config,
        BTreeMap::new(),
        Tools::default(),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap()
    .client;
    for field in 0..14 {
        let expected = perturb(&original, field, &seed);
        let result = client
            .command(Command::UpdateRolePrompt {
                role: original.name.clone(),
                expected,
                prompt: seed.clone(),
            })
            .await;
        assert!(
            matches!(result, Err(Error::InvalidTransition(_))),
            "field {field}: {result:?}"
        );
        assert_eq!(
            client.snapshot().await.unwrap().roles[&original.name],
            original
        );
    }
    client
        .command(Command::UpdateRolePrompt {
            role: original.name.clone(),
            expected: original.clone(),
            prompt: seed.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        client.snapshot().await.unwrap().roles[&original.name].system_prompt,
        seed
    );
    client.shutdown().await.unwrap();
}

/// 每次只改变一个完整字段或一个有序序列的顺序。
fn perturb(original: &Role, field: usize, seed: &str) -> Role {
    let mut expected = original.clone();
    match field {
        0 => expected.name.push_str(seed),
        1 => expected.system_prompt.push_str(seed),
        2 => expected.system_prompt_file = Some(seed.into()),
        3 => expected.tools.push(seed.into()),
        4 => expected.tools.swap(0, 1),
        5 => expected.capabilities.push(seed.into()),
        6 => expected.capabilities.swap(0, 1),
        7 => expected.permissions.swap(0, 1),
        8 => expected.write = !expected.write,
        9 => expected.execute = !expected.execute,
        10 => expected.manage = !expected.manage,
        11 => expected.confirm_write = !expected.confirm_write,
        12 => expected.permissions[0].id.push_str(seed),
        _ => expected.permissions[0].effect = permission::Effect::Allow,
    }
    expected
}

#[cfg(unix)]
#[tokio::test]
async fn non_utf8_prompt_path_fails_at_role_configuration_boundary() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut role = AgentSettings::demo().roles[0].clone();
            role.system_prompt_file =
                Some(OsString::from_vec(vec![0xff]).into());
            assert!(matches!(role.validate(), Err(Error::Configuration(_))));
            let mut config = AgentSettings::demo();
            config.roles[0] = role.clone();
            assert!(matches!(config.validate(), Err(Error::Configuration(_))));
            let client = start(
                AgentSettings::demo(),
                BTreeMap::new(),
                Tools::default(),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            assert!(matches!(
                client.command(Command::UpdateRole(role.clone())).await,
                Err(Error::Configuration(_))
            ));
            let original =
                client.snapshot().await.unwrap().roles[&role.name].clone();
            assert!(matches!(
                client
                    .command(Command::UpdateRolePrompt {
                        role: role.name.clone(),
                        expected: role,
                        prompt: "new prompt".into(),
                    })
                    .await,
                Err(Error::InvalidTransition(_))
            ));
            assert_eq!(
                client.snapshot().await.unwrap().roles[&original.name],
                original
            );
            client.shutdown().await.unwrap();
        })
        .await;
}
