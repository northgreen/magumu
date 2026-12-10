//! 工具目录的只读搜索与分层导航；所有条目来自单次检视报告。
use crate::framework::{BufferId, WindowId};
use crate::render::content::ContentItem;
use crate::scene::text::{Line, Span, Style};
use crate::{AppBuffer, Ui};
use magumu_session_api::tool_inspection::ToolInspection;
use magumu_session_api::{Error, Result, capability::Member};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
mod detail;

/// 排版后的拥有型目录，在计算池构造并在窗口间共享。
pub(crate) struct Catalog {
    pub agent: magumu_session_api::Id,
    pub revision: u64,
    pub title: String,
    pub(crate) rows: Vec<Row>,
    pub(crate) root_len: usize,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Key {
    Member(Member),
    Role(String),
    RoleMember(String, Member),
}
#[derive(Clone)]
pub(crate) struct Row {
    pub(crate) key: Key,
    pub(crate) label: String,
    pub(crate) name: String,
    pub(crate) status: String,
    pub(crate) summary: String,
    pub(crate) detail: String,
    pub(crate) detail_lines: Option<Vec<Line<'static>>>,
    pub(crate) members: Option<Vec<Key>>,
}
impl Row {
    pub(crate) fn new(
        key: Key,
        name: &str,
        status: &str,
        summary: &str,
        detail: String,
        members: Option<Vec<Key>>,
    ) -> Self {
        let name = single_line(name);
        let status = single_line(status);
        let summary = single_line(summary);
        Self {
            key,
            label: format!("{name} · {status}\n{summary}"),
            name,
            status,
            summary,
            detail: safe(&detail),
            detail_lines: None,
            members,
        }
    }
    fn item(&self) -> ContentItem {
        let mut heading = Line::from(vec![
            Span::styled(self.name.clone(), Style::group("ui.title")),
            Span::styled(
                format!(" · {}", self.status),
                Style::group("diagnostic.info"),
            ),
        ]);
        heading.overflow = crate::scene::Overflow::Ellipsis;
        let mut summary =
            Line::styled(self.summary.clone(), Style::group("ui.muted"));
        summary.overflow = crate::scene::Overflow::Ellipsis;
        let mut item = ContentItem::new(self.label.clone());
        item.styled_lines = Some(vec![heading, summary]);
        item
    }
}
fn single_line(text: &str) -> String {
    safe(text).split_whitespace().collect::<Vec<_>>().join(" ")
}
#[derive(Clone)]
struct Page {
    row: Option<usize>,
    query: String,
    selected: usize,
}
/// 窗口局部导航状态；关闭窗口显式取消在途查询。
#[derive(Clone)]
pub(crate) struct State {
    pub cancel: CancellationToken,
    pub ticket: std::rc::Rc<()>,
    pub failed: bool,
    pub heading: String,
    catalog: Option<Arc<Catalog>>,
    page: Page,
    history: Vec<Page>,
    visible: Vec<Option<usize>>,
}
impl State {
    pub fn loading(cancel: CancellationToken) -> Self {
        Self {
            cancel,
            ticket: std::rc::Rc::new(()),
            failed: false,
            heading: "INSPECT TOOLS".into(),
            catalog: None,
            page: Page {
                row: None,
                query: String::new(),
                selected: 0,
            },
            history: vec![],
            visible: vec![],
        }
    }
}

pub(crate) fn safe(text: &str) -> String {
    text.chars()
        .flat_map(|ch| {
            if ch.is_control() && ch != '\n' && ch != '\t' {
                ch.escape_default().collect::<Vec<_>>()
            } else {
                vec![ch]
            }
        })
        .collect()
}
fn lines(text: &str) -> Vec<Line<'static>> {
    safe(text)
        .lines()
        .map(|line| Line::from(line.to_owned()))
        .collect()
}
/// 输入输出 Schema 和策略仅排版为文本，保留真实参数求值状态。
pub(crate) fn catalog(report: ToolInspection) -> Result<Catalog> {
    let mut rows = vec![];
    let permissions = format!(
        "权限配置（参数尚未求值）\n{:#?}\n授权上限：{:?}\n提示：{:?}",
        report.permissions, report.authority, report.warnings,
    );
    for group in report.groups {
        let definition = group.definition;
        let detail = format!(
            "组 {}\n{}\nselected={} live={} approved={} pending={} revision={}",
            definition.name,
            definition.description,
            group.selected,
            group.live,
            group.approved,
            group.pending,
            group.revision,
        );
        let status = if group.pending {
            "待发现"
        } else if !group.live {
            "已离线"
        } else if !group.approved {
            "待批准"
        } else if group.selected {
            "已启用"
        } else {
            "未启用"
        };
        rows.push(Row::new(
            Key::Member(Member::Capability(definition.name.clone())),
            &format!("组 {}", definition.name),
            status,
            &definition.description,
            detail,
            Some(definition.members.into_iter().map(Key::Member).collect()),
        ));
    }
    for tool in report.tools {
        let spec = &tool.spec;
        let mut detail = format!(
            concat!(
                "工具 {}\n{}\nenabled={} · generation={}\n",
                "permission={:?}\n参数授权：尚未求值（NotEvaluated）\n",
                "default_policy\n{}\ninput schema\n{}\noutput schema\n{}"
            ),
            spec.name,
            spec.description,
            tool.enabled,
            spec.generation,
            spec.permission,
            serde_json::to_string_pretty(&spec.default_policy)?,
            serde_json::to_string_pretty(&spec.input)?,
            serde_json::to_string_pretty(&spec.output)?,
        );
        detail.push_str(&format!(
            "\n来源链：{:#?}\n{}",
            tool.sources, permissions
        ));
        let mut row = Row::new(
            Key::Member(Member::Tool(spec.name.clone())),
            &format!("工具 {}", spec.name),
            if tool.enabled {
                "已启用"
            } else {
                "未启用"
            },
            &spec.description,
            detail,
            None,
        );
        row.detail_lines = Some(detail::tool(&tool, &permissions)?);
        rows.push(row);
    }
    let root_len = rows.len();
    let members = rows
        .iter()
        .filter_map(|row| row.members.as_ref())
        .flatten()
        .cloned()
        .collect::<Vec<_>>();
    for key in members {
        if rows.iter().any(|row| row.key == key) {
            continue;
        }
        let detail = format!("成员 {key:?}\n当前检视范围没有该成员的声明");
        rows.push(Row::new(
            key,
            "声明成员",
            "缺少声明",
            &detail,
            detail.clone(),
            None,
        ));
    }
    let mode = format!("{:?}", report.mode).to_lowercase();
    Ok(Catalog {
        agent: report.agent,
        revision: report.revision,
        title: format!(
            "INSPECT TOOLS · {mode} · agent {} · revision {}",
            report.agent, report.revision
        ),
        rows,
        root_len,
    })
}
pub(crate) fn focused(ui: &Ui) -> bool {
    ui.desktop
        .focused()
        .and_then(|id| ui.desktop.window(id))
        .and_then(|w| ui.desktop.buffer(w.buffer))
        .is_some_and(|b| b.content.inspection.is_some())
}
pub(crate) fn publish(ui: &mut Ui, buffer: BufferId, catalog: Catalog) {
    if let Some(buffer) = ui.desktop.buffer_mut(buffer) {
        buffer.content.inspection.as_mut().unwrap().catalog =
            Some(Arc::new(catalog));
    }
    refresh(ui, buffer);
}
fn render(content: &mut AppBuffer) -> String {
    let state = content.inspection.as_mut().unwrap();
    if state.failed {
        return format!("{} · 查询已结束 · Esc关闭", state.heading);
    }
    let Some(catalog) = state.catalog.as_ref() else {
        return format!("{} · 正在读取目录…", state.heading);
    };
    content.items.clear();
    content.lines.clear();
    state.visible.clear();
    let current = state.page.row.map(|index| &catalog.rows[index]);
    if let Some(row) = current.filter(|row| row.members.is_none()) {
        content.lines = row
            .detail_lines
            .clone()
            .unwrap_or_else(|| lines(&row.detail));
        return format!("{} · Esc返回列表", row.label.lines().next().unwrap());
    }
    let members = current.and_then(|row| row.members.as_ref());
    if let Some(row) = current {
        let mut item = ContentItem::new(format!(
            "{}\n↓选择成员 · Enter下钻 · Esc返回",
            row.detail
        ));
        let mut detail = lines(&item.text);
        if let Some(first) = detail.first_mut() {
            first.style = Style::group("ui.title");
        }
        detail.push(Line::default());
        item.styled_lines = Some(detail);
        content.items.push(item);
        state.visible.push(None);
    }
    let query = state.page.query.to_lowercase();
    for (index, row) in catalog.rows.iter().enumerate() {
        if (members.is_none() && index >= catalog.root_len)
            || members.is_some_and(|members| !members.contains(&row.key))
            || !row.label.to_lowercase().contains(&query)
        {
            continue;
        }
        content.items.push(row.item());
        state.visible.push(Some(index));
    }
    if content.items.is_empty() {
        content.lines = lines("没有匹配条目 · Backspace修改搜索 · Esc关闭");
    }
    format!(
        "{} · 搜索: {} · Enter详情 · Esc返回",
        catalog.title,
        safe(&state.page.query)
    )
}
fn refresh(ui: &mut Ui, buffer: BufferId) {
    let mut title = String::new();
    let _ = ui.desktop.update_buffer(buffer, |content| {
        title = render(content);
    });
    let windows = ui
        .desktop
        .windows()
        .filter(|w| w.buffer == buffer)
        .map(|w| w.id)
        .collect::<Vec<_>>();
    for window in windows {
        let _ = ui
            .desktop
            .decorate_window(window, Some(title.clone()), true);
    }
    ui.content_generation = ui.content_generation.wrapping_add(1);
}
/// 复用全局 buffers 动作的搜索键位，详情仍通过原滚动动作阅读。
pub(crate) fn action(
    ui: &mut Ui,
    action: &str,
    args: &serde_json::Value,
) -> Result<bool> {
    let window = ui.desktop.focused().unwrap();
    let view = ui.desktop.window(window).unwrap();
    let (buffer, selection) = (view.buffer, view.viewport.selection);
    let state = ui
        .desktop
        .buffer_mut(buffer)
        .unwrap()
        .content
        .inspection
        .as_mut()
        .unwrap();
    match action {
        "ui.escape" => {
            let Some(page) = state.history.pop() else {
                return Ok(false);
            };
            state.page = page;
        }
        "buffers.close" => return Ok(true),
        "buffers.open" => {
            let Some(Some(row)) = state.visible.get(selection) else {
                return Ok(true);
            };
            let row = *row;
            state.page.selected = selection;
            state.history.push(state.page.clone());
            state.page = Page {
                row: Some(row),
                query: String::new(),
                selected: 0,
            };
        }
        "buffers.insert" | "buffers.backspace" => {
            if state.page.row.is_some_and(|index| {
                state
                    .catalog
                    .as_ref()
                    .is_some_and(|c| c.rows[index].members.is_none())
            }) {
                return Ok(true);
            }
            if action == "buffers.insert" {
                state.page.query.push_str(
                    args.get("text").and_then(|v| v.as_str()).unwrap_or(""),
                );
            } else {
                state.page.query.pop();
            }
            state.page.selected = 0;
        }
        _ => return Err(Error::InvalidArguments(action.into())),
    }
    let selected = state.page.selected;
    let view = ui.desktop.viewport_mut(window).unwrap();
    view.selection = selected;
    view.scroll = 0;
    view.follow = false;
    refresh(ui, buffer);
    Ok(true)
}
/// 关闭承载窗口时取消等待，查询任务随后显式排空 Scope。
pub(crate) fn closing(ui: &Ui, window: WindowId) {
    if let Some(state) = ui
        .desktop
        .window(window)
        .and_then(|w| ui.desktop.buffer(w.buffer))
        .and_then(|b| b.content.inspection.as_ref())
    {
        state.cancel.cancel();
    }
}

#[cfg(test)]
#[path = "tool_inspection/tests.rs"]
mod tests;
