//! 内容页签的单行纯布局；绘制和鼠标使用相同的可见字素矩形。
use crate::framework::*;
use ratatui::layout::Rect;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// 绘制和命中共用窗口自身的页签栏策略。
pub(crate) fn visible(window: &Window) -> bool {
    window.has_tab_bar()
}

/// 自绘面板与普通内容在同一窗口坐标中绘制页签栏。
pub(crate) fn draw(
    frame: &mut ratatui::Frame,
    ui: &crate::Ui,
    window: &Window,
    area: Rect,
) {
    for label in layout(&ui.desktop, window, area) {
        frame.render_widget(
            ratatui::widgets::Paragraph::new(label.text)
                .style(super::theme(ui).style("ui.surface")),
            label.area,
        );
    }
}

/// 一个实际显示的页签，序号对应窗口原引用列表。
#[derive(Debug)]
pub(crate) struct Label {
    pub index: usize,
    pub area: Rect,
    pub text: String,
}

/// 页签行固定在装饰之后，与正文滚动位置独立。
pub(crate) fn row(window: &Window, area: Rect) -> Rect {
    let content = window.options.content_rect(area);
    let height = u16::from(visible(window)).min(content.height);
    Rect::new(content.x, content.y, content.width, height)
}

/// 按终端显示列裁剪字素；裁剪后的空余列保持空白且没有命中。
pub(crate) fn layout<T>(
    desktop: &Desktop<T>,
    window: &Window,
    area: Rect,
) -> Vec<Label> {
    let row = row(window, area);
    if row.is_empty() {
        return Vec::new();
    }
    let mut x = row.x;
    let mut labels = Vec::new();
    for (index, id) in window.buffer_tabs.iter().flatten().enumerate() {
        let Some(buffer) = desktop.buffer(*id) else {
            continue;
        };
        let marker = if *id == window.buffer { "● " } else { "○ " };
        let title = buffer
            .title
            .chars()
            .map(|ch| if ch.is_control() { ' ' } else { ch })
            .collect::<String>();
        let label = format!("{marker}{title} ");
        let remaining = usize::from(row.right().saturating_sub(x));
        let (text, width) = clip(&label, remaining);
        if width > 0 {
            labels.push(Label {
                index,
                area: Rect::new(x, row.y, width as u16, 1),
                text,
            });
            x += width as u16;
        }
        if label.width() > remaining || x == row.right() {
            break;
        }
    }
    labels
}

fn clip(label: &str, available: usize) -> (String, usize) {
    let mut text = String::new();
    let mut width = 0;
    for grapheme in label.graphemes(true) {
        let columns = grapheme.width();
        if width + columns > available {
            break;
        }
        text.push_str(grapheme);
        width += columns;
    }
    (text, width)
}

#[cfg(test)]
mod tests;
