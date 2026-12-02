use magumu_agent::*;
use std::{collections::BTreeMap, rc::Rc};
#[tokio::test(flavor = "current_thread")]
async fn role_prompt_compare_and_swap_keeps_permissions_and_accepts_empty() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let client = start_in_application(
                app.clone(),
                Config::demo(),
                BTreeMap::from([(
                    "demo".into(),
                    Rc::new(DemoModel) as Rc<dyn Model>,
                )]),
                Tools::in_application(app.clone()),
                Journal::memory(),
                Snapshot::default(),
            )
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
            client
                .command(Command::UpdateRolePrompt {
                    role: updated.name.clone(),
                    expected: updated,
                    prompt: "".into(),
                })
                .await
                .unwrap();
            assert_eq!(
                client.snapshot().await.unwrap().roles["reviewer"]
                    .system_prompt,
                ""
            );
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}
