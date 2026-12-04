//! 零文件 I/O 消息会话；事实权威绑定真实 core 签发者代次。
use crate::content::Message;
use crate::execution::*;
use crate::facts::*;
use crate::interfaces::*;
use composition_compat::portable::{CallContext, ServiceRef};
use composition_compat::{Error, Result, Value};
use composition_core::ActivationOwner;
use composition_host::Scope;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

/// 共享内存中的消息历史与事实权威；克隆句柄共用同一执行状态。
///
/// 发布时绑定真实 core 所有者代次；记录与确认均通过受管能力完成。
#[derive(Clone)]
pub struct MemorySession(Rc<RefCell<State>>);
struct State {
    epoch: String,
    origin: Option<ActivationOwner>,
    execution: ExecutionId,
    template: PreparedTurn,
    messages: Vec<Message>,
    entries: Vec<Fact>,
    keys: BTreeMap<(u64, u8), usize>,
    confirmed: u64,
    next_turn: u64,
    started: bool,
    finished: bool,
}
impl MemorySession {
    /// 初始消息、模型、工具与请求选项均由调用者显式提供。
    pub fn new(execution: ExecutionId, template: PreparedTurn) -> Self {
        Self(Rc::new(RefCell::new(State {
            epoch: String::new(),
            origin: None,
            execution,
            messages: template.request.messages.clone(),
            template,
            entries: Vec::new(),
            keys: BTreeMap::new(),
            confirmed: 0,
            next_turn: 0,
            started: false,
            finished: false,
        })))
    }
    /// 克隆当前已记录事实，包含尚未确认的条目；仅供观察，未签发确认回执。
    pub fn snapshot(&self) -> Vec<Fact> {
        self.0.borrow().entries.clone()
    }
    /// 绑定前拒绝签发；导出的 Facts 还由 core 校验实时代次与授权。
    fn record(&self, fact: Fact) -> CallResult<Sequence> {
        let mut state = self.0.borrow_mut();
        state.check_execution(&fact.execution)?;
        let key = (fact.turn, fact.body.kind());
        if let Some(index) = state.keys.get(&key).copied() {
            if state.entries[index] != fact {
                return Err(failure(FailureKind::Conflict, "fact_conflict"));
            }
            return Ok(state.sequence(index as u64 + 1));
        }
        let ordinal = u64::try_from(state.entries.len())
            .ok()
            .and_then(|value| value.checked_add(1))
            .ok_or_else(|| {
                failure(FailureKind::Storage, "sequence_exhausted")
            })?;
        let index = state.entries.len();
        state.keys.insert(key, index);
        state.entries.push(fact);
        Ok(state.sequence(ordinal))
    }
    fn confirm(&self, sequence: Sequence) -> CallResult<Receipt> {
        let mut state = self.0.borrow_mut();
        state.check_execution(&sequence.execution)?;
        if sequence.owner_epoch != state.epoch {
            return Err(failure(FailureKind::Ownership, "owner_epoch"));
        }
        if sequence.ordinal == 0
            || sequence.ordinal > state.entries.len() as u64
        {
            return Err(failure(
                FailureKind::UnknownSequence,
                "unknown_sequence",
            ));
        }
        state.confirmed = state.confirmed.max(sequence.ordinal);
        Ok(Receipt {
            confirmed: state.sequence(state.confirmed),
        })
    }
    fn next(&self, cursor: Cursor) -> CallResult<NextTurn> {
        let mut state = self.0.borrow_mut();
        state.check_execution(&cursor.execution)?;
        if state.finished
            || cursor.turn != state.next_turn
            || (cursor.turn == 0
                && (state.started || !state.entries.is_empty()))
        {
            return Err(failure(
                FailureKind::Conflict,
                "execution_already_started",
            ));
        }
        if cursor.turn > 0 && state.append_previous(&cursor)? {
            state.finished = true;
            return Ok(NextTurn::Finish);
        }
        state.started = true;
        state.next_turn = state
            .next_turn
            .checked_add(1)
            .ok_or_else(|| failure(FailureKind::Protocol, "turn_exhausted"))?;
        let mut turn = state.template.clone();
        turn.request.id = format!("{}:{}", turn.request.id, cursor.turn);
        turn.request.messages = state.messages.clone();
        Ok(NextTurn::Request(Box::new(turn)))
    }
    /// 同一真实 origin 可重新导出；其他 origin 必须建立全新会话。
    pub async fn publish(
        &self,
        ctx: &CallContext,
        owner: &Scope,
    ) -> Result<(ServiceRef<TurnSource>, ServiceRef<Facts>)> {
        let bound = self.0.borrow().origin.is_some();
        let _existing = if bound { Some(self.pin().await?) } else { None };
        let source = self.clone();
        let record = self.clone();
        let confirm = self.clone();
        let facts = Facts {
            record: Rc::new(move |_, fact| {
                let memory = record.clone();
                Box::pin(async move {
                    let _lease = memory.pin().await?;
                    Ok(memory.record(fact))
                })
            }),
            confirm: Rc::new(move |_, sequence| {
                let memory = confirm.clone();
                Box::pin(async move {
                    let _lease = memory.pin().await?;
                    Ok(memory.confirm(sequence))
                })
            }),
        };
        let facts = ctx.publish(Rc::new(facts))?;
        let Value::Object(candidate) = facts.clone().into_value() else {
            return Err(Error::InvalidOperation(
                "内存权威需要本地 origin".into(),
            ));
        };
        let _lease = candidate.pin_live_owner().await?;
        let identity = owner.context().identity();
        if !candidate.originates_from(&owner.application().runtime(), identity)
        {
            return Err(Error::InvalidOperation(
                "内存权威与声明的 Scope 签发者失配".into(),
            ));
        }
        self.bind(owner.context().core_owner())?;
        let turns = TurnSource(Rc::new(move |ctx, (cursor, control)| {
            let memory = source.clone();
            Box::pin(async move {
                let _lease = memory.pin().await?;
                if let Err(error) = crate::batch::admit(&ctx, &control).await {
                    return Ok(Err(error));
                }
                Ok(memory.next(cursor))
            })
        }));
        Ok((
            ServiceRef::new(ctx.publish(Rc::new(turns))?)?,
            ServiceRef::new(facts)?,
        ))
    }
    fn bind(&self, owner: ActivationOwner) -> Result<()> {
        let mut state = self.0.borrow_mut();
        if let Some(origin) = &state.origin {
            if origin.same_owner(&owner) {
                return Ok(());
            }
            return Err(Error::InvalidOperation(
                "内存权威已绑定其他 origin".into(),
            ));
        }
        static NEXT: AtomicU64 = AtomicU64::new(1);
        state.epoch = format!(
            "memory:{:?}:{}",
            owner.identity(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        state.origin = Some(owner);
        Ok(())
    }
    async fn pin(&self) -> Result<composition_core::CallLease> {
        let origin = self.0.borrow().origin.clone().ok_or(Error::Closed)?;
        origin.pin_live().await.map_err(Error::from)
    }
}
impl State {
    fn check_execution(&self, execution: &ExecutionId) -> CallResult<()> {
        if self.origin.is_some() && execution == &self.execution {
            return Ok(());
        }
        Err(failure(FailureKind::Ownership, "execution_owner"))
    }
    fn sequence(&self, ordinal: u64) -> Sequence {
        Sequence {
            owner_epoch: self.epoch.clone(),
            execution: self.execution.clone(),
            ordinal,
        }
    }
    fn append_previous(&mut self, cursor: &Cursor) -> CallResult<bool> {
        let receipt = cursor.confirmed.as_ref().ok_or_else(|| {
            failure(FailureKind::Ownership, "missing_receipt")
        })?;
        self.check_receipt(receipt)?;
        let previous = cursor
            .previous_model
            .as_ref()
            .ok_or_else(|| failure(FailureKind::Protocol, "missing_model"))?;
        self.check_previous(
            cursor.turn - 1,
            1,
            &FactBody::ModelCompleted(Box::new(previous.clone())),
            receipt,
        )?;
        if let Some(error) = &previous.failure {
            return Err(error.clone());
        }
        let finish =
            previous.message.finish.as_ref().ok_or_else(|| {
                failure(FailureKind::Protocol, "missing_finish")
            })?;
        if let Some(error) = finish.failure() {
            return Err(error);
        }
        let calls = &previous.message.calls;
        let expected = if calls.is_empty() {
            crate::model::StopReason::Stop
        } else {
            crate::model::StopReason::ToolUse
        };
        if finish.reason != expected {
            return Err(failure(FailureKind::Protocol, "finish_call_mismatch"));
        }
        if calls.is_empty() {
            if cursor.previous_batch.is_some() {
                return Err(failure(FailureKind::Protocol, "unexpected_batch"));
            }
            self.messages.push(previous.message.clone());
            return Ok(true);
        }
        let batch = cursor
            .previous_batch
            .as_ref()
            .ok_or_else(|| failure(FailureKind::Protocol, "missing_batch"))?;
        self.check_previous(
            cursor.turn - 1,
            2,
            &FactBody::ToolBatchCompleted(batch.clone()),
            receipt,
        )?;
        if &batch.calls != calls
            || batch.replies.len() != calls.len()
            || calls
                .iter()
                .zip(&batch.replies)
                .any(|(call, reply)| call.id != reply.invocation)
        {
            return Err(failure(FailureKind::Protocol, "batch_pairing"));
        }
        self.messages.push(previous.message.clone());
        for reply in &batch.replies {
            let mut message = Message::assistant();
            message.role = "tool".into();
            // 工具内容保存在回复的 ToolOutput，保持单一载荷归属。
            message.replies = vec![reply.clone()];
            self.messages.push(message);
        }
        Ok(false)
    }
    fn check_previous(
        &self,
        turn: u64,
        kind: u8,
        body: &FactBody,
        receipt: &Receipt,
    ) -> CallResult<()> {
        let index =
            self.keys.get(&(turn, kind)).copied().ok_or_else(|| {
                failure(FailureKind::Ownership, "missing_fact")
            })?;
        if &self.entries[index].body != body
            || index as u64 + 1 > receipt.confirmed.ordinal
        {
            return Err(failure(
                FailureKind::Ownership,
                "unconfirmed_previous",
            ));
        }
        Ok(())
    }
    fn check_receipt(&self, receipt: &Receipt) -> CallResult<()> {
        self.check_execution(&receipt.confirmed.execution)?;
        if receipt.confirmed.owner_epoch == self.epoch
            && receipt.confirmed.ordinal > 0
            && receipt.confirmed.ordinal <= self.confirmed
        {
            return Ok(());
        }
        Err(failure(FailureKind::Ownership, "invalid_receipt"))
    }
}
fn failure(kind: FailureKind, code: &str) -> CallFailure {
    CallFailure::kernel(kind, code, "内存消息会话的事实或归属校验失败")
}

#[cfg(test)]
mod tests;
