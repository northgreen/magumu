//! 有界输入调用队列，与终端事件共同轮询并按接收顺序推进。
//!
//! select 切换分支时保留队首调用；DesktopSession 关闭受管作用域之前，
//! 先释放队列以取消调用观察。全局退出键可以撤销等待并优先执行。
use crate::components::{DesktopSession, InputAction, InputReply};
use futures_util::{FutureExt, future::LocalBoxFuture};
use magumu_session_api::{Error, Result};
use std::{collections::VecDeque, future::poll_fn, task::Poll, time::Instant};

const MAX_EVENTS: usize = 256;
const MAX_BYTES: usize = 1024 * 1024;

type Call = LocalBoxFuture<'static, Completion>;

/// 启动交接保留同一输入流、在途调用和已接受命令，消费顺序随所有权转移。
#[derive(Default)]
pub(crate) struct InputHandoff {
    pub events: crossterm::event::EventStream,
    pub calls: InputDispatch,
    pub replies: Vec<InputReply>,
}

pub(crate) struct Completion {
    pub result: Result<InputReply>,
    pub viewport: bool,
}

#[derive(Default)]
pub(crate) struct InputDispatch {
    calls: VecDeque<(usize, Call)>,
    kinds: VecDeque<&'static str>,
    bytes: usize,
    waiting_since: Option<Instant>,
    waiting_reported: bool,
    last_progress: Option<Instant>,
    overload: Option<(crate::notifications::Target, u64)>,
}

impl InputDispatch {
    pub fn len(&self) -> usize {
        self.calls.len()
    }
    pub fn is_empty(&self) -> bool {
        self.calls.is_empty()
    }

    pub fn enqueue(
        &mut self,
        ui: &DesktopSession,
        action: InputAction,
    ) -> Result<()> {
        let kind = match &action {
            InputAction::Mouse(event) => match event.kind {
                crossterm::event::MouseEventKind::Moved => "motion",
                crossterm::event::MouseEventKind::Drag(_) => "drag",
                crossterm::event::MouseEventKind::Down(_)
                | crossterm::event::MouseEventKind::Up(_) => "button",
                _ => "wheel",
            },
            InputAction::Key(_) => "key",
            InputAction::Paste(_) => "paste",
            _ => "other",
        };
        if kind == "motion"
            && ui.ignores_mouse_motion(
                self.kinds.iter().all(|kind| *kind == "motion"),
            )
        {
            return Ok(());
        }
        // 焦点切换尚未完成时保留最新位置，合并的尾项尚未开始调用。
        // 已聚焦的终端和可替换提供者继续接收完整的移动序列。
        if kind == "motion"
            && self.calls.len() > 1
            && self.kinds.back() == Some(&"motion")
            && ui.ignores_mouse_motion(true)
        {
            let (bytes, _) = self.calls.pop_back().unwrap();
            self.kinds.pop_back();
            self.bytes -= bytes;
        }
        if let InputAction::Key(key) = &action
            && ui.is_quit_key(*key)
        {
            let (ui, key) = (ui.clone(), *key);
            self.clear();
            return self.push(
                0,
                async move {
                    let revision =
                        ui.state().borrow().failure_notification_revision();
                    let result = ui.dispatch_quit(key).await;
                    let notified =
                        ui.state().borrow().failure_notification_revision()
                            != revision;
                    if let Err(error) = &result
                        && !notified
                    {
                        ui.notify_action_failure("input.dispatch", error);
                    }
                    Completion {
                        result,
                        viewport: false,
                    }
                }
                .boxed_local(),
            );
        }
        let bytes = match &action {
            InputAction::Paste(text) => text.len(),
            _ => std::mem::size_of::<InputAction>(),
        };
        let ui = ui.clone();
        self.push_kind(
            bytes,
            kind,
            async move {
                // 前序焦点和布局输入完成后，再确定滚轮的实际目标。
                let viewport = match &action {
                    InputAction::Mouse(event) => {
                        matches!(
                            event.kind,
                            crossterm::event::MouseEventKind::ScrollUp
                                | crossterm::event::MouseEventKind::ScrollDown
                        ) && ui.wheel_viewport_only(event.column, event.row)
                    }
                    _ => false,
                };
                let revision =
                    ui.state().borrow().failure_notification_revision();
                let result = ui.dispatch(action).await;
                let notified =
                    ui.state().borrow().failure_notification_revision()
                        != revision;
                if let Err(error) = &result
                    && !notified
                {
                    ui.notify_action_failure("input.dispatch", error);
                }
                Completion { result, viewport }
            }
            .boxed_local(),
        )
    }

    fn push(&mut self, bytes: usize, call: Call) -> Result<()> {
        self.push_kind(bytes, "other", call)
    }

    fn push_kind(
        &mut self,
        bytes: usize,
        kind: &'static str,
        call: Call,
    ) -> Result<()> {
        if self.calls.len() >= MAX_EVENTS
            || bytes > MAX_BYTES.saturating_sub(self.bytes)
        {
            return Err(Error::InvalidTransition(format!(
                "输入队列已满（最多 {MAX_EVENTS} 项、{MAX_BYTES} 字节）；\
                 本次输入已拒绝，已接收的输入继续按序处理"
            )));
        }
        if self.calls.is_empty() {
            self.waiting_since = Some(Instant::now());
            self.waiting_reported = false;
        }
        self.bytes += bytes;
        self.calls.push_back((bytes, call));
        self.kinds.push_back(kind);
        Ok(())
    }

    pub async fn next(&mut self) -> Completion {
        poll_fn(|cx| {
            let Some((_, call)) = self.calls.front_mut() else {
                return Poll::Pending;
            };
            let Poll::Ready(completion) = call.as_mut().poll(cx) else {
                return Poll::Pending;
            };
            let (bytes, _) = self.calls.pop_front().unwrap();
            self.kinds.pop_front();
            self.bytes -= bytes;
            self.last_progress = Some(Instant::now());
            self.waiting_since = if self.calls.is_empty() {
                None
            } else {
                Some(Instant::now())
            };
            self.waiting_reported = false;
            Poll::Ready(completion)
        })
        .await
    }

    pub fn clear(&mut self) {
        self.calls.clear();
        self.kinds.clear();
        self.bytes = 0;
        self.waiting_since = None;
        self.waiting_reported = false;
    }

    pub fn waiting_notice(&mut self) -> Option<String> {
        self.waiting_notice_at(Instant::now())
    }

    fn waiting_notice_at(&mut self, now: Instant) -> Option<String> {
        if self.waiting_reported
            || now.duration_since(self.waiting_since?).as_millis() < 250
        {
            return None;
        }
        self.waiting_reported = true;
        self.trace("waiting", now);
        Some(format!("输入处理中…（排队 {} 项）", self.calls.len()))
    }

    pub fn rejected(&mut self, ui: &DesktopSession, error: &Error) {
        let state = ui.state();
        let mut state = state.borrow_mut();
        let (target, count) = self.overload.get_or_insert_with(|| {
            let target = state.input_overload_target();
            (target, 0)
        });
        *count = count.saturating_add(1);
        state.notify_target(
            crate::notifications::Level::Error,
            format!("{error}；本轮累计拒绝 {count} 次输入"),
            *target,
        );
        if *count == 1 {
            self.trace("rejected", Instant::now());
        }
    }

    pub fn progressed(&mut self, ui: &DesktopSession) {
        // 回落到半容量后再结束本轮过载，持续突发期间复用同一提醒。
        if self.calls.len() > MAX_EVENTS / 2 || self.bytes > MAX_BYTES / 2 {
            return;
        }
        let Some((target, count)) = self.overload.take() else {
            return;
        };
        ui.state().borrow_mut().notify_target(
            crate::notifications::Level::Info,
            format!("输入队列已恢复；本轮累计拒绝 {count} 次输入"),
            target,
        );
        self.trace("recovered", Instant::now());
    }

    fn trace(&self, status: &'static str, now: Instant) {
        tracing::warn!(
            event = "input_queue",
            status,
            head_kind = self.kinds.front().copied().unwrap_or("empty"),
            len = self.calls.len(),
            bytes = self.bytes,
            elapsed_ms = self
                .waiting_since
                .map_or(0, |start| now.duration_since(start).as_millis()
                    as u64),
            last_progress_ms = self
                .last_progress
                .map_or(0, |start| now.duration_since(start).as_millis()
                    as u64),
            "输入队列状态"
        );
    }
}

#[cfg(test)]
#[path = "input_dispatch_tests.rs"]
mod tests;
