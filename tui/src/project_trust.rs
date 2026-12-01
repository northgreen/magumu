//! 业务装配前的受管短界面，复用业务终端的恢复守卫。
use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind},
    execute,
    terminal::{EnterAlternateScreen, enable_raw_mode},
};
use ratatui::{
    Terminal,
    backend::CrosstermBackend,
    widgets::{Block, Borders, Paragraph, Wrap},
};
use std::io::{IsTerminal, stdout};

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

/// 独立启动审查；任何输入失败由恢复守卫回收终端。
pub fn confirm(project: &str, changes: &[String]) -> std::io::Result<Decision> {
    if !std::io::stdin().is_terminal() || !stdout().is_terminal() {
        return Ok(Decision::Restricted);
    }
    let _guard = crate::Guard;
    enable_raw_mode()?;
    execute!(stdout(), EnterAlternateScreen)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout()))?;
    let mut offset = 0u16;
    let text = format!(
        "项目：{project}\n当前状态：受限（项目来源尚未执行）\n\n\
         项目来源可能启动命令、模块或外部服务。请审查以下来源。\n\
         ↑/↓ 滚动；可在另一终端查看文件正文。\n\n{}\n\n\
         [1] 仅本次  [2] 记住当前 worktree  [3/Esc] 保持受限",
        changes.join("\n")
    );
    loop {
        terminal.draw(|frame| {
            frame.render_widget(
                Paragraph::new(text.as_str())
                    .block(
                        Block::default()
                            .title(" 项目信任审查 ")
                            .borders(Borders::ALL),
                    )
                    .wrap(Wrap { trim: false })
                    .scroll((offset, 0)),
                frame.area(),
            );
        })?;
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        match key.code {
            KeyCode::Char('1') => return Ok(Decision::Once),
            KeyCode::Char('2') => return Ok(Decision::Remember),
            KeyCode::Char('3') | KeyCode::Esc => {
                return Ok(Decision::Restricted);
            }
            KeyCode::Down => offset = offset.saturating_add(1),
            KeyCode::Up => offset = offset.saturating_sub(1),
            _ => {}
        }
    }
}
