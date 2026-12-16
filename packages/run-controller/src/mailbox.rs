//! 邮件沿已有会话轮次与请求准入交付，Actor 独占状态写入。
use crate::coordinator::Engine;
use crate::*;
#[path = "components/mail_trigger.rs"]
pub(crate) mod trigger;

impl Engine {
    pub(crate) async fn refresh_mail_trigger(&mut self) {
        let application = self.client.application();
        if self.stopping || application.cancellation().is_cancelled() {
            self.mail_trigger_active = false;
            return;
        }
        self.mail_trigger_active = match trigger::active(&application).await {
            Ok(active) => active,
            Err(error) => {
                tracing::warn!(%error, "无法读取邮件唤醒组件状态");
                false
            }
        };
    }

    pub(crate) fn schedule_mail(&mut self, agents: &[Id]) {
        if !self.mail_trigger_active {
            return;
        }
        let mut queued = false;
        for &agent in agents {
            queued |= self.queue_mail(agent);
        }
        if queued {
            self.publish(EventKind::Changed);
        }
    }

    /// 空闲收件人获得一个调度项；同一待发轮次合并后来邮件。
    pub(crate) fn queue_mail(&mut self, agent: Id) -> bool {
        if !self.mail_trigger_active
            || self.snapshot.agent_lifecycle.contains_key(&agent)
            || self.snapshot.workspace_failures.contains_key(&agent)
        {
            return false;
        }
        if self.active_input_run(agent).is_some() {
            return false;
        }
        let pending = self.snapshot.mail.iter().any(|mail| {
            mail.to == agent && mail.delivery == MailDelivery::Pending
        });
        if !pending {
            return false;
        }
        let Some(owner) = self.snapshot.agents.get(&agent) else {
            return false;
        };
        let session = owner.session;
        let queued = owner.queue.iter().copied().find(|id| {
            self.snapshot.mail.iter().any(|mail| {
                mail.to == agent
                    && mail.delivery == MailDelivery::Queued { execution: *id }
            }) && self.snapshot.turns.get(id).is_some_and(|turn| {
                turn.execution.state == TaskState::Queued
                    && turn.execution.attempts.is_empty()
            })
        });
        let execution = queued.unwrap_or_else(|| {
            let id = self.id();
            self.snapshot.turns.insert(
                id,
                ConversationTurn {
                    session,
                    execution: Execution {
                        id,
                        title: "处理 Agent 来信".into(),
                        blocks: vec![],
                        assigned: Some(agent),
                        state: TaskState::Queued,
                        revision: 0,
                        lease: 1,
                        attempts: vec![],
                        result: None,
                        error: None,
                        authority: None,
                        ceiling: None,
                        handoff_ceilings: Default::default(),
                    },
                },
            );
            self.snapshot.agents.get_mut(&agent).unwrap().queue.push(id);
            id
        });
        for mail in &mut self.snapshot.mail {
            if mail.to == agent && mail.delivery == MailDelivery::Pending {
                mail.delivery = MailDelivery::Queued { execution };
            }
        }
        true
    }

    /// 在上下文准备时冻结邮件身份，后来信件留给下一次请求。
    pub(crate) fn prepare_mail(&mut self, run: Id) -> Result<()> {
        let record = self.snapshot.runs.get(&run).ok_or(Error::Cancelled)?;
        let mail = magumu_collaboration::pending_mail(
            &self.snapshot.mail,
            record.agent,
            record.task,
        );
        self.controls.get_mut(&run).ok_or(Error::Cancelled)?.mail = mail;
        Ok(())
    }

    /// 请求准入与交付事实在同一次 Actor 提交中确认。
    pub(crate) fn admit_mail(&mut self, run: Id, request_index: Option<usize>) {
        let Some(control) = self.controls.get_mut(&run) else {
            return;
        };
        let ids = std::mem::take(&mut control.mail);
        if ids.is_empty() {
            return;
        }
        for mail in &mut self.snapshot.mail {
            if ids.contains(&mail.id)
                && matches!(
                    mail.delivery,
                    MailDelivery::Pending | MailDelivery::Queued { .. }
                )
            {
                mail.delivery = MailDelivery::Delivered { run, request_index };
            }
        }
        self.publish(EventKind::Changed);
    }

    pub(crate) fn pending_mail(&self, run: Id) -> Vec<Id> {
        let Some(record) = self.snapshot.runs.get(&run) else {
            return vec![];
        };
        magumu_collaboration::pending_mail(
            &self.snapshot.mail,
            record.agent,
            record.task,
        )
    }
}

/// 恢复只重新排队尚未交付的新邮件；旧记录和已交付事实保持原样。
pub(crate) fn recover_mail(snapshot: &mut Snapshot) {
    let pending = snapshot
        .mail
        .iter()
        .filter_map(|mail| {
            let MailDelivery::Queued { execution } = mail.delivery else {
                return None;
            };
            snapshot
                .execution(execution)
                .is_some_and(|record| !record.state.terminal())
                .then_some(mail.id)
        })
        .collect::<Vec<_>>();
    for mail in &mut snapshot.mail {
        if pending.contains(&mail.id) {
            mail.delivery = MailDelivery::Pending;
        }
    }
    snapshot.scheduling.clear();
}

/// 启动时解析新交付记录的关联，避免缺失执行身份进入消费流程。
pub(crate) fn validate_mail(snapshot: &Snapshot) -> Result<()> {
    validate_mail_with_request_counts(snapshot, |_| None)
}

/// 冷 Run 的精确请求数优先；无计数时使用已载入的请求数。
pub(crate) fn validate_mail_with_request_counts(
    snapshot: &Snapshot,
    cold_request_count: impl Fn(Id) -> Option<usize>,
) -> Result<()> {
    for mail in &snapshot.mail {
        let valid = match mail.delivery {
            MailDelivery::RecipientDestroyed => {
                snapshot.retired_agents.contains_key(&mail.to)
            }
            MailDelivery::Historical => true,
            MailDelivery::Pending => snapshot.agents.contains_key(&mail.to),
            MailDelivery::Queued { execution } => snapshot
                .execution(execution)
                .is_some_and(|execution| execution.assigned == Some(mail.to)),
            MailDelivery::Delivered { run, request_index } => {
                snapshot.runs.get(&run).is_some_and(|record| {
                    record.agent == mail.to
                        && request_index.is_none_or(|index| {
                            index
                                < cold_request_count(run)
                                    .unwrap_or(record.requests.len())
                        })
                })
            }
        };
        if !valid {
            return Err(Error::Configuration(format!(
                "邮件 {} 交付关联缺少匹配执行身份",
                mail.id,
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN: Id = 11;
    const RECIPIENT: Id = 2;
    const COUNT: usize = 3;

    fn delivered_mail(request_index: Option<usize>) -> Snapshot {
        let mut snapshot = Snapshot::default();
        snapshot.runs.insert(
            RUN,
            Run {
                id: RUN,
                agent: RECIPIENT,
                task: 3,
                subject: ExecutionSubject::Task(3),
                lease: 1,
                state: RunState::Completed,
                prompt: String::new(),
                tools: vec![],
                text: String::new(),
                error: None,
                steps: COUNT,
                input_tokens: 0,
                output_tokens: 0,
                requests: vec![],
            },
        );
        snapshot.mail.push(Mail {
            id: 12,
            from: 1,
            to: RECIPIENT,
            task: None,
            reply_to: None,
            text: "来信".into(),
            delivery: MailDelivery::Delivered {
                run: RUN,
                request_index,
            },
        });
        snapshot
    }

    fn cold_request_count(id: Id) -> Option<usize> {
        (id == RUN).then_some(COUNT)
    }

    #[test]
    fn delivered_mail_checks_the_exact_cold_request_bound() {
        let last = delivered_mail(Some(COUNT - 1));
        validate_mail_with_request_counts(&last, cold_request_count).unwrap();
        assert!(matches!(validate_mail(&last), Err(Error::Configuration(_))));

        let past_end = delivered_mail(Some(COUNT));
        assert!(matches!(
            validate_mail_with_request_counts(&past_end, cold_request_count),
            Err(Error::Configuration(_))
        ));
    }

    #[test]
    fn delivered_mail_without_index_requires_only_the_matching_run() {
        let snapshot = delivered_mail(None);
        validate_mail(&snapshot).unwrap();
        validate_mail_with_request_counts(&snapshot, |_| {
            panic!("无请求下标的交付无需读取请求数")
        })
        .unwrap();
    }

    #[test]
    fn cold_request_count_cannot_replace_run_or_recipient() {
        for index in [Some(COUNT - 1), None] {
            let mut snapshot = delivered_mail(index);
            snapshot.mail[0].to = 4;
            assert!(matches!(
                validate_mail_with_request_counts(
                    &snapshot,
                    cold_request_count
                ),
                Err(Error::Configuration(_))
            ));

            snapshot.mail[0].to = RECIPIENT;
            snapshot.runs.remove(&RUN);
            assert!(matches!(
                validate_mail_with_request_counts(
                    &snapshot,
                    cold_request_count
                ),
                Err(Error::Configuration(_))
            ));
        }
    }
}
