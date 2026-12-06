//! 有界输入调用队列，与终端事件共同轮询并按接收顺序推进。
//!
//! select 切换分支时保留队首调用；DesktopSession 关闭受管作用域之前，
//! 先释放队列以取消调用观察。全局退出键可以撤销等待并优先执行。
use crate::components::{DesktopSession, InputAction, InputReply};
use futures_util::{FutureExt, future::LocalBoxFuture};
use magumu_orchestration::{Error, Result};
use std::{collections::VecDeque, future::poll_fn, task::Poll, time::Instant};

const MAX_EVENTS: usize = 256;
const MAX_BYTES: usize = 1024 * 1024;

type Call = LocalBoxFuture<'static, Completion>;

pub(crate) struct Completion {
    pub result: Result<InputReply>,
    pub viewport: bool,
}

#[derive(Default)]
pub(crate) struct InputDispatch {
    calls: VecDeque<(usize, Call)>,
    bytes: usize,
    waiting_since: Option<Instant>,
    waiting_reported: bool,
}

impl InputDispatch {
    pub fn is_empty(&self) -> bool {
        self.calls.is_empty()
    }

    pub fn enqueue(
        &mut self,
        ui: &DesktopSession,
        action: InputAction,
    ) -> Result<()> {
        if let InputAction::Key(key) = &action
            && ui.is_quit_key(*key)
        {
            let (ui, key) = (ui.clone(), *key);
            self.clear();
            return self.push(
                0,
                async move {
                    Completion {
                        result: ui.dispatch_quit(key).await,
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
        self.push(
            bytes,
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
                Completion {
                    result: ui.dispatch(action).await,
                    viewport,
                }
            }
            .boxed_local(),
        )
    }

    fn push(&mut self, bytes: usize, call: Call) -> Result<()> {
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
            self.bytes -= bytes;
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
        self.bytes = 0;
        self.waiting_since = None;
        self.waiting_reported = false;
    }

    pub fn waiting_notice(&mut self) -> Option<String> {
        if self.waiting_reported
            || self.waiting_since?.elapsed().as_millis() < 250
        {
            return None;
        }
        self.waiting_reported = true;
        Some(format!("输入处理中…（排队 {} 项）", self.calls.len()))
    }
}

#[cfg(test)]
#[path = "input_dispatch_tests.rs"]
mod tests;
