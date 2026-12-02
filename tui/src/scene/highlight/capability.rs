//! 终端能力只参与paint样式。16色以标准ANSI近似，实际色值由终端调色板决定
use ratatui::style::{Color, Style};

#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
)]
#[component_value(name = "ui.theme.color_mode", version = 1)]
#[serde(rename_all = "snake_case")]
/// 主题着色模式；只影响paint，不参与内容或几何缓存键
pub enum ColorMode {
    /// 按一次捕获的终端能力选择
    #[default]
    Auto,
    /// 24位RGB
    Truecolor,
    /// xterm 256色近似
    #[serde(rename = "256")]
    Ansi256,
    /// 标准ANSI 16色近似，实际颜色由终端调色板决定
    #[serde(rename = "16")]
    Ansi16,
    /// 无颜色，选择/诊断仍可使用文字效果
    Mono,
}

/// 宿主捕获一次环境；测试可显式注入，不修改进程全局环境
#[derive(Clone, Debug, Default)]
pub struct TerminalColors {
    /// 捕获时是否存在NO_COLOR环境变量
    pub no_color: bool,
    /// 捕获的COLORTERM值
    pub color_term: String,
    /// 捕获的TERM值
    pub term: String,
}
impl TerminalColors {
    /// 只读捕获当前环境，不修改全局环境
    pub fn from_env() -> Self {
        Self {
            no_color: std::env::var_os("NO_COLOR").is_some(),
            color_term: std::env::var("COLORTERM").unwrap_or_default(),
            term: std::env::var("TERM").unwrap_or_default(),
        }
    }
    /// 显式模式直接使用；Auto按NO_COLOR/dumb、真彩、256色、16色顺序选择
    pub fn resolve(&self, requested: ColorMode) -> ColorMode {
        if requested != ColorMode::Auto {
            return requested;
        }
        if self.no_color || self.term == "dumb" {
            return ColorMode::Mono;
        }
        if matches!(self.color_term.as_str(), "truecolor" | "24bit") {
            return ColorMode::Truecolor;
        }
        if self.term.contains("256color") {
            return ColorMode::Ansi256;
        }
        ColorMode::Ansi16
    }
}

pub(super) fn quantize(mut style: Style, mode: ColorMode) -> Style {
    style.fg = style.fg.and_then(|color| convert(color, mode));
    style.bg = style.bg.and_then(|color| convert(color, mode));
    style.underline_color =
        style.underline_color.and_then(|color| convert(color, mode));
    style
}
fn convert(color: Color, mode: ColorMode) -> Option<Color> {
    if mode == ColorMode::Mono {
        return None;
    }
    if mode == ColorMode::Truecolor || color == Color::Reset {
        return Some(color);
    }
    let rgb = match color {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Indexed(index) => xterm(index),
        _ => return Some(color),
    };
    let count = if mode == ColorMode::Ansi256 { 256 } else { 16 };
    let index = (0..count)
        .min_by_key(|index| distance(rgb, xterm(*index as u8)))
        .unwrap();
    Some(if count == 256 {
        Color::Indexed(index as u8)
    } else {
        ANSI[index]
    })
}
fn distance(a: (u8, u8, u8), b: (u8, u8, u8)) -> i32 {
    let dr = i32::from(a.0) - i32::from(b.0);
    let dg = i32::from(a.1) - i32::from(b.1);
    let db = i32::from(a.2) - i32::from(b.2);
    dr * dr + dg * dg + db * db
}
fn xterm(index: u8) -> (u8, u8, u8) {
    const BASE: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (128, 0, 0),
        (0, 128, 0),
        (128, 128, 0),
        (0, 0, 128),
        (128, 0, 128),
        (0, 128, 128),
        (192, 192, 192),
        (128, 128, 128),
        (255, 0, 0),
        (0, 255, 0),
        (255, 255, 0),
        (0, 0, 255),
        (255, 0, 255),
        (0, 255, 255),
        (255, 255, 255),
    ];
    if index < 16 {
        return BASE[index as usize];
    }
    if index >= 232 {
        let gray = 8 + (index - 232) * 10;
        return (gray, gray, gray);
    }
    let level = [0, 95, 135, 175, 215, 255];
    let n = (index - 16) as usize;
    (level[n / 36], level[n / 6 % 6], level[n % 6])
}
const ANSI: [Color; 16] = [
    Color::Black,
    Color::Red,
    Color::Green,
    Color::Yellow,
    Color::Blue,
    Color::Magenta,
    Color::Cyan,
    Color::Gray,
    Color::DarkGray,
    Color::LightRed,
    Color::LightGreen,
    Color::LightYellow,
    Color::LightBlue,
    Color::LightMagenta,
    Color::LightCyan,
    Color::White,
];
