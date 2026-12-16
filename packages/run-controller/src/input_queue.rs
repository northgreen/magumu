//! Actor 单写者输入裁决：稳定身份、FIFO 交付与 LIFO 撤回。
use crate::coordinator::Engine;
use crate::*;
use magumu_session_api::components::withdrawn_draft::WithdrawnDraft;

impl Engine {
    pub(crate) fn active_input_run(&self, agent: Id) -> Option<Id> {
        let task = self.snapshot.agents.get(&agent)?.current?;
        let run = *self.snapshot.execution(task)?.attempts.last()?;
        self.controls
            .get(&run)
            .is_some_and(|control| !control.input_closed)
            .then_some(run)
    }

    fn pending_input(&self, agent: Id, requested: Option<Id>) -> Result<Id> {
        let owner = self
            .snapshot
            .agents
            .get(&agent)
            .ok_or_else(|| Error::Unknown("agent".into()))?;
        let interjections = self
            .snapshot
            .interjections
            .iter()
            .filter(|item| {
                item.agent == agent
                    && item.session == owner.session
                    && !item.delivered
                    && !item.withdrawn
            })
            .map(|item| item.id);
        let turns = self
            .snapshot
            .turns
            .values()
            .filter(|turn| {
                turn.session == owner.session
                    && turn.execution.assigned == Some(agent)
                    && turn.execution.state == TaskState::Queued
                    && !self.snapshot.mail.iter().any(|mail| {
                        mail.delivery
                            == MailDelivery::Queued {
                                execution: turn.execution.id,
                            }
                    })
            })
            .map(|turn| turn.execution.id);
        interjections
            .chain(turns)
            .filter(|id| requested.is_none_or(|requested| requested == *id))
            .max()
            .ok_or_else(|| {
                Error::InvalidTransition("输入已交付、已撤回或身份无效".into())
            })
    }

    pub(crate) fn withdraw_input(
        &mut self,
        agent: Id,
        requested: Option<Id>,
    ) -> Result<Id> {
        let id = self.pending_input(agent, requested)?;
        if let Some(item) = self
            .snapshot
            .interjections
            .iter_mut()
            .find(|item| item.id == id && !item.delivered)
        {
            item.withdrawn = true;
        } else {
            let turn = &mut self.snapshot.turns.get_mut(&id).unwrap().execution;
            turn.state = TaskState::Cancelled;
            turn.revision += 1;
            self.snapshot
                .agents
                .get_mut(&agent)
                .unwrap()
                .queue
                .retain(|queued| *queued != id);
        }
        self.publish(EventKind::Changed);
        Ok(id)
    }

    pub(crate) fn withdrawn_draft(&self, id: Id) -> Result<WithdrawnDraft> {
        if let Some(item) = self
            .snapshot
            .interjections
            .iter()
            .find(|item| item.id == id && item.withdrawn)
        {
            return Ok(draft(item.agent, &item.text, &item.blocks));
        }
        let input = &self
            .snapshot
            .turns
            .get(&id)
            .filter(|turn| turn.execution.state == TaskState::Cancelled)
            .ok_or_else(|| Error::InvalidTransition("撤回记录已失效".into()))?
            .execution;
        let agent = input.assigned.ok_or(Error::Cancelled)?;
        Ok(draft(agent, &input.title, &input.blocks))
    }

    pub(crate) fn update_input(
        &mut self,
        agent: Id,
        id: Id,
        text: String,
        blocks: Vec<ContentBlock>,
    ) -> Result<Id> {
        if (text.trim().is_empty() && blocks.is_empty())
            || text.len() > 2_097_152
        {
            return Err(Error::InvalidArguments(
                "输入需要 1..2MiB 正文".into(),
            ));
        }
        crate::attachments::validate_blocks(&blocks)?;
        self.pending_input(agent, Some(id))?;
        if let Some(item) = self
            .snapshot
            .interjections
            .iter_mut()
            .find(|item| item.id == id && !item.delivered)
        {
            item.text = text;
            item.blocks = blocks;
        } else {
            let turn = &mut self.snapshot.turns.get_mut(&id).unwrap().execution;
            turn.title = text;
            turn.blocks = blocks;
            turn.revision += 1;
        }
        self.publish(EventKind::Changed);
        Ok(id)
    }

    /// 先核销插话再加入普通 FIFO；重复终态通知无法产生第二次转移。
    pub(crate) fn settle_inputs(&mut self, run: Id) {
        let pending = self
            .snapshot
            .interjections
            .iter_mut()
            .filter(|item| {
                item.run == Some(run) && !item.delivered && !item.withdrawn
            })
            .map(|item| {
                item.delivered = true;
                (item.id, item.agent, item.text.clone(), item.blocks.clone())
            })
            .collect::<Vec<_>>();
        for (id, agent, text, blocks) in pending {
            // 内容已经在接受和修改边界校验；主体在 Run 排空前仍然存在。
            if let Err(error) =
                self.queue_message_with_id(agent, text, blocks, Some(id))
            {
                self.snapshot.notices.push(format!(
                    "Run {run} 待发输入转移失败：{}",
                    error.kind(),
                ));
            }
        }
    }
}

fn draft(agent: Id, text: &str, blocks: &[ContentBlock]) -> WithdrawnDraft {
    let images = blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Image { image } => Some(image.clone()),
            _ => None,
        })
        .collect();
    WithdrawnDraft {
        agent,
        text: text.into(),
        images,
    }
}
