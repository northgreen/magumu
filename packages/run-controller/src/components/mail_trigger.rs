//! Optional application-wide wake policy for pending agent mail.
use crate::{Application, Error, Result};
use composition_compat::component_interface;

const INTERFACE: &str = "agent.mail_trigger/v1";

#[derive(composition_host::Component)]
struct MailTrigger {}

#[component_interface(namespace = "agent", name = "mail_trigger", version = 1)]
impl MailTrigger {
    /// An active provider enables the actor's existing idle wake rules.
    pub fn wake_on_pending_mail(&self) -> composition_compat::Result<bool> {
        Ok(true)
    }
}

pub(crate) async fn install(application: &Application) -> Result<()> {
    application
        .install::<MailTrigger>(MailTriggerInputs {})
        .await
        .map_err(bridge)?;
    Ok(())
}

// Resolve only core lifecycle state. The actor never waits for provider code.
pub(crate) async fn active(application: &Application) -> Result<bool> {
    application
        .provider(INTERFACE)
        .await
        .map(|provider| provider.is_some())
        .map_err(bridge)
}

fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("邮件唤醒组件：{error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;
    use std::{collections::BTreeMap, rc::Rc, time::Duration};

    #[tokio::test]
    async fn retired_mail_trigger_preserves_mail_and_explicit_turns() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let path = root.path().join("mail.jsonl");
                let (journal, snapshot) = Journal::open(&path).unwrap();
                let started = start(
                    AgentSettings::demo(),
                    BTreeMap::from([(
                        "test".into(),
                        Rc::new(ScriptedModel(Default::default()))
                            as Rc<dyn Model>,
                    )]),
                    Tools::default(),
                    journal,
                    snapshot,
                )
                .unwrap();
                let app = started.runtime.application();
                let client = started.client;
                let mut agents = Vec::new();
                for name in ["sender", "recipient"] {
                    agents.push(
                        client
                            .command(Command::CreateAgent {
                                name: name.into(),
                                role: "reviewer".into(),
                                model: "test".into(),
                                workspace: root.path().into(),
                            })
                            .await
                            .unwrap(),
                    );
                }
                let (from, to) = (agents[0], agents[1]);
                let provider = app.provider(INTERFACE).await.unwrap().unwrap();
                app.retire(provider.fiber).await.unwrap();
                assert!(!active(&app).await.unwrap());

                let id = client
                    .command(Command::Send {
                        from,
                        to,
                        task: None,
                        reply_to: None,
                        text: "preserved mail".into(),
                    })
                    .await
                    .unwrap();
                let saved = Journal::read_latest(&path).unwrap();
                assert!(saved.runs.is_empty());
                assert!(saved.turns.is_empty());
                let [mail] = saved.mail.as_slice() else {
                    panic!("expected one persisted mail record");
                };
                assert_eq!(mail.id, id);
                assert_eq!(mail.delivery, MailDelivery::Pending);

                let mut events = client.subscribe();
                let turn = client
                    .command(Command::SendMessage {
                        agent: to,
                        text: "explicit user turn".into(),
                        blocks: vec![],
                    })
                    .await
                    .unwrap();
                tokio::time::timeout(Duration::from_secs(10), async {
                    loop {
                        let saved = Journal::read_latest(&path).unwrap();
                        if saved.turns[&turn].execution.state.terminal() {
                            assert_eq!(saved.turns.len(), 1);
                            let execution = &saved.turns[&turn].execution;
                            assert_eq!(execution.state, TaskState::Completed);
                            let [run] = execution.attempts.as_slice() else {
                                panic!("expected one explicit run");
                            };
                            assert_eq!(
                                saved.mail[0].delivery,
                                MailDelivery::Delivered {
                                    run: *run,
                                    request_index: Some(0),
                                },
                            );
                            break;
                        }
                        events.recv().await.unwrap();
                    }
                })
                .await
                .unwrap();
                client.shutdown().await.unwrap();
            })
            .await;
    }
}
