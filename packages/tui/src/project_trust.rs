//! 主界面的项目信任模态；宿主确认独立于 Agent 业务提问。
use crate::{Ui, components::DesktopSession, framework::*};
use crossterm::event::{KeyCode, KeyEvent};
use magumu_session_api::{Error, Result};
use ratatui::{
    Frame,
    layout::Rect,
    widgets::{Paragraph, Wrap},
};

/// 项目来源的明确审批决定。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// 仅当前进程使用。
    Once,
    /// 成功关闭后保存当前快照。
    Remember,
    /// 继续使用用户与全局来源。
    Restricted,
}

/// 启动审查的冻结展示数据，不携带执行能力。
pub struct ReviewPanel {
    /// 本次启动的项目路径。
    pub project: String,
    /// 已发现的来源及其变更说明。
    pub changes: Vec<String>,
}

pub(crate) struct PendingReview {
    window: WindowId,
    text: String,
    offset: u16,
    reply: tokio::sync::oneshot::Sender<Decision>,
}

impl DesktopSession {
    /// 在已显示的主页面上询问信任；关闭 Desktop 会取消等待。
    pub async fn confirm_project_trust(
        &self,
        panel: ReviewPanel,
    ) -> Result<Decision> {
        let (reply, answer) = tokio::sync::oneshot::channel();
        self.state()
            .borrow_mut()
            .open_project_review(panel, reply)?;
        self.input_notice(
            crate::notifications::Level::Info,
            "项目：受限 · 等待信任确认".into(),
        );
        answer.await.map_err(|_| Error::Interrupted)
    }
}

impl Ui {
    fn open_project_review(
        &mut self,
        panel: ReviewPanel,
        reply: tokio::sync::oneshot::Sender<Decision>,
    ) -> Result<()> {
        if self.project_review.is_some() {
            return Err(Error::InvalidTransition("信任确认已打开".into()));
        }
        let tab = self
            .desktop
            .active_tab()
            .ok_or_else(|| Error::InvalidTransition("主界面尚未装配".into()))?;
        let buffer = self
            .desktop
            .create_buffer("项目信任审查", crate::AppBuffer::extension());
        let window = self
            .desktop
            .open_float(
                tab,
                buffer,
                FloatPlacement {
                    modal: true,
                    ..Default::default()
                },
                true,
            )
            .map_err(|e| Error::Protocol(e.to_string()))?;
        self.desktop
            .set_window_options(
                window,
                WindowOptions {
                    border: false,
                    backdrop: Backdrop::Dim,
                    ..Default::default()
                },
            )
            .map_err(|e| Error::Protocol(e.to_string()))?;
        self.project_review = Some(PendingReview {
            window,
            offset: 0,
            reply,
            text: format!(
                "项目信任审查\n项目：{}\n\
                 当前状态：受限（项目来源尚未执行）\n\n\
                 项目来源可能启动命令、模块或外部服务。\n\
                 ↑/↓ 滚动；可在另一终端查看文件正文。\n\n{}",
                panel.project,
                panel.changes.join("\n"),
            ),
        });
        Ok(())
    }

    pub(crate) fn project_review_key(&mut self, key: KeyEvent) -> bool {
        let Some(review) = &mut self.project_review else {
            return false;
        };
        let decision = match key.code {
            KeyCode::Char('1') => Some(Decision::Once),
            KeyCode::Char('2') => Some(Decision::Remember),
            KeyCode::Char('3') | KeyCode::Esc => Some(Decision::Restricted),
            KeyCode::Down => {
                review.offset = review.offset.saturating_add(1);
                None
            }
            KeyCode::Up => {
                review.offset = review.offset.saturating_sub(1);
                None
            }
            _ => None,
        };
        if let Some(decision) = decision {
            let review = self.project_review.take().unwrap();
            match self.desktop.close_window(review.window) {
                Ok(_) => {
                    let _ = review.reply.send(decision);
                }
                Err(error) => {
                    self.message = error.to_string();
                }
            }
        }
        true
    }

    pub(crate) fn render_project_review(
        &self,
        frame: &mut Frame,
        window: WindowId,
        area: Rect,
    ) -> bool {
        let Some(review) = &self.project_review else {
            return false;
        };
        if review.window != window {
            return false;
        }
        let style = crate::render::theme(self).style("command.surface");
        let inner = area.inner(ratatui::layout::Margin::new(1, 1));
        frame.render_widget(Paragraph::new("").style(style), area);
        let body = Rect {
            height: inner.height.saturating_sub(2),
            ..inner
        };
        frame.render_widget(
            Paragraph::new(review.text.as_str())
                .style(style)
                .wrap(Wrap { trim: false })
                .scroll((review.offset, 0)),
            body,
        );
        let footer = Rect {
            y: inner.bottom().saturating_sub(2),
            height: inner.height.min(2),
            ..inner
        };
        frame.render_widget(
            Paragraph::new(
                "[1] 仅本次  [2] 记住当前 worktree\n[3/Esc] 保持受限",
            )
            .style(style),
            footer,
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(16))]
        #[test]
        fn review_restores_original_focus_and_layout(
            width in 48u16..180,
            height in 12u16..60,
            selected in 0usize..4,
            project in "[a-z]{1,32}",
        ) {
            let mut ui = Ui::new(Default::default());
            let tab = ui.desktop.active_tab().unwrap();
            let focus = ui.desktop.focused();
            let layout = ui.desktop.tab(tab).unwrap().layout.clone();
            let (reply, mut answer) = tokio::sync::oneshot::channel();
            ui.open_project_review(ReviewPanel {
                project,
                changes: vec![],
            }, reply).unwrap();
            prop_assert!(ui.desktop.modal().is_some());
            let window = ui.project_review.as_ref().unwrap().window;
            let area = Rect::new(0, 0, width, height);
            let placed = ui.desktop.arrange(area).into_iter()
                .find(|placement| placement.window == window).unwrap();
            prop_assert_eq!(placed.area.intersection(area), placed.area);
            prop_assert!(placed.area.width < width);
            let keys = [KeyCode::Char('1'), KeyCode::Char('2'),
                KeyCode::Char('3'), KeyCode::Esc];
            ui.project_review_key(KeyEvent::new(
                keys[selected], crossterm::event::KeyModifiers::NONE,
            ));
            let decisions = [Decision::Once, Decision::Remember,
                Decision::Restricted, Decision::Restricted];
            prop_assert_eq!(answer.try_recv().unwrap(), decisions[selected]);
            prop_assert_eq!(ui.desktop.focused(), focus);
            prop_assert_eq!(&ui.desktop.tab(tab).unwrap().layout, &layout);
            prop_assert!(ui.desktop.modal().is_none());
            prop_assert!(ui.desktop.window(window).is_none());
        }
    }
}
