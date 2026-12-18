//! 内容页签的单行纯布局；绘制和鼠标使用相同的可见字素矩形。
use crate::framework::*;
use ratatui::layout::Rect;
use ratatui::text::Line;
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
    let theme = super::theme(ui);
    frame
        .buffer_mut()
        .set_style(row(window, area), theme.style("buffer_tab.inactive"));
    for label in layout(&ui.desktop, window, area) {
        let area = label.area;
        frame.render_widget(label.line(&theme), area);
    }
}

/// 一个实际显示的页签，序号对应窗口原引用列表。
#[derive(Clone, Debug)]
pub(crate) struct Label {
    pub index: usize,
    pub area: Rect,
    pub text: String,
    active: bool,
}

impl Label {
    fn line(
        self,
        theme: &crate::scene::highlight::ResolvedTheme,
    ) -> Line<'static> {
        let group = if self.active {
            "buffer_tab.active"
        } else {
            "buffer_tab.inactive"
        };
        Line::styled(self.text, theme.style(group))
    }
}

/// 页签行固定在窗口顶部，与正文滚动位置独立。
pub(crate) fn row(window: &Window, area: Rect) -> Rect {
    let height = window.decoration_rect(area).y - area.y;
    Rect::new(area.x, area.y, area.width, height)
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
        let active = *id == window.buffer;
        let title = buffer
            .title
            .chars()
            .map(|ch| if ch.is_control() { ' ' } else { ch })
            .collect::<String>();
        let label = format!(" {title} ");
        let remaining = usize::from(row.right().saturating_sub(x));
        let (text, width) = clip(&label, remaining);
        if width > 0 {
            labels.push(Label {
                index,
                area: Rect::new(x, row.y, width as u16, 1),
                text,
                active,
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
