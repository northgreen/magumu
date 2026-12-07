use magumu_run_controller::*;
use std::{collections::BTreeMap, rc::Rc};
#[tokio::test(flavor = "current_thread")]
async fn role_prompt_compare_and_swap_keeps_permissions_and_rejects_empty() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let client = start_in_application(
                app.clone(),
                magumu_run_controller::AgentSettings::demo(),
                BTreeMap::from([(
                    "demo".into(),
                    Rc::new(DemoModel) as Rc<dyn Model>,
                )]),
                Tools::in_application(app.clone()),
                Journal::memory(),
                Snapshot::default(),
            )
            .map(|started| started.client)
            .unwrap();
            let original =
                client.snapshot().await.unwrap().roles["reviewer"].clone();
            client
                .command(Command::UpdateRolePrompt {
                    role: original.name.clone(),
                    expected: original.clone(),
                    prompt: "新的明确规则".into(),
                })
                .await
                .unwrap();
            let updated =
                client.snapshot().await.unwrap().roles["reviewer"].clone();
            assert_eq!(updated.system_prompt, "新的明确规则");
            assert_eq!(updated.tools, original.tools);
            assert_eq!(updated.write, original.write);
            assert_eq!(updated.execute, original.execute);
            assert!(matches!(
                client
                    .command(Command::UpdateRolePrompt {
                        role: original.name.clone(),
                        expected: original,
                        prompt: "迟到覆盖".into()
                    })
                    .await,
                Err(Error::InvalidTransition(_))
            ));
            let before_reject = client.snapshot().await.unwrap();
            let result = client
                .command(Command::UpdateRolePrompt {
                    role: updated.name.clone(),
                    expected: updated.clone(),
                    prompt: "".into(),
                })
                .await;
            // Role公开契约要求内联正文和文件来源至少保留一项。
            assert!(matches!(
                result,
                Err(Error::Configuration(message))
                    if message == "role name/prompt must not be empty"
            ));
            let after_reject = client.snapshot().await.unwrap();
            assert_eq!(after_reject.roles["reviewer"], updated);
            assert_eq!(after_reject.sequence, before_reject.sequence);
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}
