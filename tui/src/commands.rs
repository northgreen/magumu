//! 命令的展示描述与窗口局部候选，不负责执行或授予能力
//!
//! 三种入口共享命令目录：输入 `/` 的候选、F9 命令面板、命令注册的
//! shortcut。前两者只把命令词填入编辑器，随后 Enter 才提交；shortcut
//! 直接解析为 `command:/名称` 动作。Keymap 只决定哪个输入触发哪个动作，
//! Action 派发负责固定目标、排队与调用，命令目录负责找到当前代次的处理器
//!
//! 名称、usage、description 来自命令提供者，shortcut 是可选的显示/绑定
//! 元数据；generation 由目录注册时分配，防止旧候选或排队调用命中同名新命令。
//! 下方 COMMANDS 只是内置提供者的声明源，生产目录还包含动态注册的扩展命令
//!
//! 描述不包含处理器或业务权限。公共 ui.commands 只能注册提示型回调；
//! 返回 Builtin 业务操作需要受限 ui.command_control，不能靠描述、按键绑定
//! 或返回一段看起来像命令的文本获得宿主权限
use crate::editor::Editor;
pub(crate) mod entities;
pub(crate) mod matcher;
mod syntax;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.command.description", version = 3)]
/// 目录中的拥有型命令描述；名称与generation共同固定候选目标
pub struct SlashCommand {
    /// 含前导斜杠的唯一命令词
    pub name: String,
    /// 由syntax生成的参数用法；注册时不接受不一致的双重声明
    pub usage: String,
    /// 参数语法及只读候选源声明，不授予执行能力
    pub syntax: crate::command_syntax::CommandSyntax,
    /// 面向用户的中文用途说明
    pub description: String,
    /// 可选键序列，由Keymap目录编译为command:动作
    #[serde(default)]
    pub shortcut: Option<String>,
    #[serde(default)]
    /// 注册输入必须为0；目录快照中的正数标识本次注册，不是公开协议版本
    pub generation: u64,
}
/// 仅供内置提供者注册的静态元数据，不是执行函数表
pub(crate) struct CommandTemplate {
    /// 内置命令词，含前导斜杠。
    pub name: &'static str,
    /// 面向用户的中文用途说明。
    pub description: &'static str,
}
macro_rules! commands {
    ($(($name:literal, $description:literal)),* $(,)?) => {
        pub(crate) const COMMANDS: &[CommandTemplate] = &[
            $(CommandTemplate {
                name: $name,
                description: $description,
            }),*
        ];
    };
}
commands![
    ("/keymap", "查看当前有效Keymap定义"),
    ("/which-key", "切换右下角键位提示"),
    ("/editor", "使用外部编辑器修改草稿或角色提示词"),
    ("/theme", "主题选择、重载与来源"),
    ("/describe-key", "解释按键，不执行动作"),
    ("/buffers", "查看 Buffer 和 Window 身份"),
    ("/agent", "创建 agent"),
    ("/task", "按预算交给当前 agent 执行显式任务"),
    ("/new-task", "创建未分配任务：目标|验收标准"),
    ("/inspect-task", "查看任务成果、预算及审查参考"),
    ("/run-task", "开始已分配任务，依赖满足后自动调度"),
    ("/dependencies", "修改任务依赖，none 清空"),
    ("/split-task", "按 JSON 子图拆分任务并保留影子参考"),
    ("/stop-task", "以明确理由将任务停止为阻塞或失败"),
    ("/taskdep", "创建依赖任务"),
    ("/assign", "分配任务，使用 /run-task 开始"),
    ("/pause", "请求暂停任务"),
    ("/resume", "恢复已暂停任务"),
    ("/cancel", "取消任务及子任务"),
    ("/handoff", "交接任务执行权"),
    ("/accept", "验收任务结果"),
    ("/rework", "退回任务返工"),
    ("/answer", "回答授权或提问"),
    ("/send", "向其他 agent 发消息"),
    ("/model", "切换模型；default 查询或设置本实例默认模型"),
    (
        "/thinking",
        "查询或设置当前 agent 推理等级；default 管理普通默认值"
    ),
    ("/stop", "停用 agent 并取消其任务"),
    ("/start", "启用 agent"),
    ("/worktree", "创建独立版本管理工作区"),
    ("/role", "加载或更新角色配置"),
    ("/load", "加载 Lua 工具定义"),
    ("/unload", "卸载动态工具"),
    ("/compress", "压缩当前 agent 的上下文"),
    (
        "/inspect",
        "检视上下文、指令与network网络审计；network支持list/body/export"
    ),
    ("/rebuild", "停用摘要并从原始历史重建"),
    ("/clear", "空闲时切换新会话，归档原文并保留草稿与附件"),
    ("/interject", "按序插话，当前工具组收尾后交付一次"),
    ("/btw", "异步运行只读旁路，继承当前主上下文快照"),
    ("/withdraw", "撤回最后待发输入到编辑器，可指定稳定 ID"),
    ("/input-edit", "按稳定 ID 修改待发输入正文和附件"),
    ("/inputs", "查询输入稳定 ID、正文和交付状态"),
    ("/subagents", "查看父 Run 内部子域、结果与资源排空状态"),
    (
        "/ctx",
        "memory/note/search/expand/reduce共用知识权威与实时权限"
    ),
    (
        "/ctx-flush",
        "保留原文和摘要，下一请求集中物化并应用待回收项"
    ),
    ("/help", "显示命令帮助"),
    ("/messages", "查看全部等级的通知历史"),
    ("/quit", "关闭运行时并退出"),
];
/// 构造尚未注册的描述；真正的generation由命令目录分配
pub(crate) fn builtins() -> Vec<SlashCommand> {
    COMMANDS
        .iter()
        .map(|command| SlashCommand {
            name: command.name.into(),
            usage: syntax::builtin(command.name).usage(),
            syntax: syntax::builtin(command.name),
            description: command.description.into(),
            shortcut: None,
            generation: 0,
        })
        .chain(
            magumu_session_api::permission::commands::descriptors()
                .into_iter()
                .map(|d| SlashCommand {
                    name: d.name,
                    usage: d.syntax.usage(),
                    syntax: d.syntax,
                    description: d.description,
                    shortcut: None,
                    generation: 0,
                }),
        )
        .collect()
}
pub(crate) fn builtin_syntax(
    name: &str,
) -> Option<crate::command_syntax::CommandSyntax> {
    if let Some(d) = magumu_session_api::permission::commands::descriptors()
        .into_iter()
        .find(|d| d.name == name)
    {
        return Some(d.syntax);
    }
    COMMANDS
        .iter()
        .any(|command| command.name == name)
        .then(|| syntax::builtin(name))
}

/// 命令名与参数共享窗口局部选择；参数菜单默认不主动选中
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Completion {
    /// 当前参数的候选投影；没有参数菜单时为空。
    pub projection: Option<CandidateProjection>,
    /// 本窗口可见的命令目录快照。
    pub catalogue: Vec<SlashCommand>,
    /// 触发候选的文本。
    query: String,
    /// 触发候选时的字节光标。
    query_cursor: usize,
    /// 当前菜单选中项索引。
    pub selected: usize,
    /// 菜单是否正在显示。
    pub active: bool,
    /// 已接受的参数值，按实体、值、显示文本保存。
    pub values: Vec<(crate::command_syntax::Entity, String, String)>,
    /// 动态候选来源键，包含代次与 owner。
    pub source_key: Option<(u64, Option<magumu_session_api::Id>, String, u64)>,
    /// 当前参数路径的投影。
    pub path: Option<crate::components::argument_completion::Projection>,
    /// 当前草稿是否已按 Esc 关闭菜单。
    dismissed: bool,
}
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct CandidateProjection {
    /// 触发候选的文本。
    pub text: String,
    /// 光标字节偏移。
    pub cursor: usize,
    /// 与文本匹配的命令快照。
    pub commands: Vec<SlashCommand>,
}
/// 宿主已核验的展示条目；参数编辑不包含执行入口
#[derive(Clone)]
pub(crate) struct MenuItem {
    /// 候选命令词。
    pub name: String,
    /// 面向用户的用途说明。
    pub description: String,
    /// 参数用法摘要。
    pub usage: String,
    /// 接受该项后写回草稿的编辑。
    pub edit: Option<crate::command_syntax::TextEdit>,
    /// 原名称中的UTF-8字素范围，绘制只读取这些范围。
    pub matches: Vec<std::ops::Range<usize>>,
}
impl Completion {
    /// Esc 隐藏当前草稿的菜单后，不再刷新它的后台源；修改文本或光标会恢复。
    pub fn allows_query(&self, editor: &Editor) -> bool {
        !self.dismissed
            || self.query != editor.text
            || self.query_cursor != editor.cursor
    }
    pub fn candidates(&mut self, editor: &Editor) -> Vec<MenuItem> {
        if self.query != editor.text || self.query_cursor != editor.cursor {
            self.query.clone_from(&editor.text);
            self.query_cursor = editor.cursor;
            self.selected = 0;
            self.active = false;
            self.dismissed = false;
        }
        let candidates = self.matching_candidates(editor);
        // 所有来源共用选择边界；异步目录和参数候选也可能在文本未变时缩减。
        self.selected = self.selected.min(candidates.len().saturating_sub(1));
        if candidates.is_empty() {
            self.active = false;
        }
        candidates
    }
    fn matching_candidates(&self, editor: &Editor) -> Vec<MenuItem> {
        if self.dismissed || editor.text.contains('\n') {
            return vec![];
        }
        let paths = self.path_candidates(editor);
        if !paths.is_empty() {
            return paths;
        }
        if !editor.text.starts_with('/') {
            return vec![];
        }
        if editor.text.chars().any(char::is_whitespace) {
            return self.parameters(editor);
        }
        if editor.cursor != editor.text.len() {
            return vec![];
        }
        let candidates = if let Some(projection) = &self.projection {
            if projection.text != editor.text
                || projection.cursor != editor.cursor
            {
                return vec![];
            }
            projection
                .commands
                .iter()
                .filter(|command| {
                    self.catalogue.iter().any(|current| {
                        current.name == command.name
                            && current.generation == command.generation
                    })
                })
                .cloned()
                .collect::<Vec<_>>()
        } else {
            self.catalogue
                .iter()
                .filter(|command| {
                    matcher::matches(&editor.text, &command.name).is_some()
                })
                .cloned()
                .collect::<Vec<_>>()
        };
        let mut candidates = candidates;
        if self.projection.is_none() {
            candidates.sort_by_key(|command| {
                matcher::matches(&editor.text, &command.name).map(|m| m.0)
            });
        }
        candidates
            .into_iter()
            .map(|command| MenuItem {
                matches: matcher::matches(&editor.text, &command.name)
                    .map_or_else(Vec::new, |m| m.1),
                name: command.name,
                description: command.description,
                usage: command.usage,
                edit: None,
            })
            .collect()
    }
    fn parameters(&self, editor: &Editor) -> Vec<MenuItem> {
        use crate::command_syntax::{ArgumentKind, tokenize};
        let tokens = tokenize(&editor.text);
        let Some(command) = tokens.first().and_then(|token| {
            self.catalogue
                .iter()
                .find(|command| command.name == token.value)
        }) else {
            return vec![];
        };
        let Some(context) = command.syntax.locate(&editor.text, editor.cursor)
        else {
            return vec![];
        };
        let mut values = vec![];
        for kind in &context.kinds {
            match kind {
                ArgumentKind::Literal(value) => {
                    values.push((value.clone(), "字面量".into(), true));
                }
                ArgumentKind::Enum(items) => values.extend(
                    items
                        .iter()
                        .map(|value| (value.clone(), "枚举".into(), true)),
                ),
                ArgumentKind::Entity(entity) => values.extend(
                    self.values
                        .iter()
                        .filter(|(source, _, _)| source == entity)
                        .map(|(_, value, label)| {
                            (value.clone(), label.clone(), false)
                        }),
                ),
                _ => {}
            }
        }
        values.sort();
        values.dedup_by(|a, b| a.0 == b.0);
        let mut ranked = values
            .into_iter()
            .filter_map(|(value, label, fuzzy)| {
                if !fuzzy && !value.starts_with(&context.prefix) {
                    return None;
                }
                let (rank, matches) =
                    matcher::matches(&context.prefix, &value)?;
                Some((rank, value, label, matches))
            })
            .collect::<Vec<_>>();
        ranked.sort_by(|a, b| a.0.cmp(&b.0));
        ranked
            .into_iter()
            .take(100)
            .filter_map(|(_, value, description, matches)| {
                let edit = context.edit(&editor.text, &value, true).ok()?;
                Some(MenuItem {
                    name: value,
                    description,
                    matches,
                    usage: command.usage.clone(),
                    edit: Some(edit),
                })
            })
            .collect()
    }
    fn path_candidates(&self, editor: &Editor) -> Vec<MenuItem> {
        let Some(path) = self
            .path
            .as_ref()
            .filter(|path| path.matches(&editor.text, editor.cursor))
        else {
            return vec![];
        };
        if !path.values.is_empty() {
            return path
                .values
                .iter()
                .filter(|value| value.value.starts_with(&path.context().prefix))
                .filter_map(|value| {
                    let directory =
                        path.context().kinds.iter().any(|kind| {
                            matches!(
                                kind,
                                crate::command_syntax::ArgumentKind::Path { .. }
                            )
                        }) && value.value.ends_with(std::path::MAIN_SEPARATOR);
                    let edit = path
                        .context()
                        .edit(&editor.text, &value.value, !directory)
                        .ok()?;
                    Some(MenuItem {
                        matches: vec![],
                        name: value.label.clone(),
                        description: value.description.clone(),
                        usage: "Tab填入 · Enter执行原草稿".into(),
                        edit: Some(edit),
                    })
                })
                .collect();
        }
        path.entries
            .iter()
            .filter_map(|entry| {
                let value = if path.attachment() {
                    format!("@{}", entry.value)
                } else {
                    entry.value.clone()
                };
                let edit = path
                    .context()
                    .edit(&editor.text, &value, !entry.directory)
                    .ok()?;
                Some(MenuItem {
                    matches: vec![],
                    name: entry.value.clone(),
                    description: if entry.directory {
                        "目录"
                    } else {
                        "文件"
                    }
                    .into(),
                    usage: "Tab填入 · 输入前缀缩小范围".into(),
                    edit: Some(edit),
                })
            })
            .collect()
    }
    pub fn intercept_enter(&mut self, editor: &Editor) -> bool {
        let candidates = self.candidates(editor);
        !candidates.is_empty() && (self.active || candidates[0].edit.is_none())
    }
    pub fn requires_validation(&self, editor: &Editor) -> bool {
        self.path
            .as_ref()
            .is_some_and(|path| path.matches(&editor.text, editor.cursor))
    }
    pub fn dismiss(&mut self, editor: &Editor) {
        // 收键可能早于Prepare；绑定真实草稿，避免下一次候选刷新重新打开菜单。
        self.query.clone_from(&editor.text);
        self.query_cursor = editor.cursor;
        self.dismissed = true;
    }
    pub fn navigate(&mut self, delta: isize, len: usize) {
        if len > 0 {
            self.selected = if !self.active
                && delta > 0
                && self.query.chars().any(char::is_whitespace)
            {
                0
            } else {
                (self.selected as isize + delta).rem_euclid(len as isize)
                    as usize
            };
            self.active = true;
        }
    }
    pub fn accept(&mut self, editor: &mut Editor) {
        let candidates = self.candidates(editor);
        if let Some(command) = candidates.get(self.selected) {
            if let Some(edit) = &command.edit {
                if let Ok(cursor) = edit.apply(&mut editor.text) {
                    editor.cursor = cursor;
                }
            } else {
                editor.text = format!("{} ", command.name);
                editor.cursor = editor.text.len();
            }
            self.active = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fuzzy_names_keep_canonical_edits_and_stable_ranking() {
        let mut editor = Editor::default();
        editor.insert("/mdl");
        let mut completion = Completion {
            catalogue: builtins(),
            ..Default::default()
        };
        let candidates = completion.candidates(&editor);
        assert_eq!(candidates[0].name, "/model");
        assert_eq!(candidates[0].matches, vec![1..2, 3..4, 5..6]);
        completion.accept(&mut editor);
        assert_eq!(editor.text, "/model ");

        editor.text = "/task".into();
        editor.cursor = editor.text.len();
        let candidates = completion.candidates(&editor);
        assert_eq!(candidates[0].name, "/task");
        assert_eq!(candidates[1].name, "/taskdep");
        completion.catalogue.clear();
        assert!(completion.candidates(&editor).is_empty());
        completion.accept(&mut editor);
        assert_eq!(editor.text, "/task");
    }

    #[test]
    fn fuzzy_literals_replace_only_the_current_utf8_token() {
        let mut editor = Editor::default();
        editor.insert("/model dflt 保留中文");
        editor.cursor = "/model dflt".len();
        let mut completion = Completion {
            catalogue: builtins(),
            ..Default::default()
        };
        assert!(!completion.intercept_enter(&editor));
        let candidates = completion.candidates(&editor);
        assert_eq!(candidates[0].name, "default");
        completion.navigate(1, candidates.len());
        assert!(completion.intercept_enter(&editor));
        completion.accept(&mut editor);
        assert_eq!(editor.text, "/model default 保留中文");
    }

    #[test]
    fn raw_tail_and_entities_keep_their_declared_matching_semantics() {
        use crate::command_syntax::Entity;
        let mut completion = Completion {
            catalogue: builtins(),
            values: vec![(Entity::Model, "demo".into(), "本地".into())],
            ..Default::default()
        };
        for text in ["/model dm", "/approve -- ^正.*则$", "/send 1 mdl"] {
            let mut editor = Editor::default();
            editor.insert(text);
            assert!(completion.candidates(&editor).is_empty(), "{text}");
        }
    }

    #[test]
    fn dismissal_before_prepare_stays_bound_to_the_current_draft() {
        let mut editor = Editor::default();
        let mut completion = Completion {
            catalogue: builtins(),
            ..Default::default()
        };
        editor.insert("/");
        assert!(!completion.candidates(&editor).is_empty());

        // 模拟一帧先绘制新草稿、Prepare尚未同步实际候选状态。
        editor.insert("mo");
        let mut painted = completion.clone();
        assert!(!painted.candidates(&editor).is_empty());
        completion.dismiss(&editor);
        assert!(!completion.allows_query(&editor));
        assert!(completion.candidates(&editor).is_empty());

        // 已排队的目录结果发布也不能重新打开同一份草稿。
        completion.projection = Some(CandidateProjection {
            text: editor.text.clone(),
            cursor: editor.cursor,
            commands: builtins(),
        });
        assert!(completion.candidates(&editor).is_empty());
        editor.insert("d");
        assert!(completion.allows_query(&editor));
        completion.projection = None;
        assert_eq!(completion.candidates(&editor)[0].name, "/model");
    }

    #[test]
    fn filtering_and_dismissal_follow_the_current_query() {
        let mut editor = Editor::default();
        let mut completion = Completion {
            catalogue: builtins(),
            ..Default::default()
        };
        editor.insert("/");
        assert_eq!(completion.candidates(&editor).len(), builtins().len());
        editor.insert("mo");
        assert_eq!(completion.candidates(&editor)[0].name, "/model");
        completion.dismiss(&editor);
        assert!(completion.candidates(&editor).is_empty());
        editor.insert("d");
        assert_eq!(completion.candidates(&editor)[0].name, "/model");
        editor.insert(" main");
        assert!(completion.candidates(&editor).is_empty());
    }
    #[test]
    fn unknown_commands_multiline_and_midline_edits_do_not_complete() {
        for text in
            ["普通文本", "/unknown", "/model main", "/model\n", " /model"]
        {
            let mut editor = Editor::default();
            editor.insert(text);
            assert!(Completion::default().candidates(&editor).is_empty());
        }
        let mut editor = Editor::default();
        editor.insert("/model");
        editor.left();
        assert!(Completion::default().candidates(&editor).is_empty());
    }
    #[test]
    fn selection_wraps_and_accept_only_fills_the_command() {
        let mut editor = Editor::default();
        editor.insert("/task");
        let mut completion = Completion {
            catalogue: builtins(),
            ..Default::default()
        };
        // 此回归只核验原有两个前缀候选的循环选择；新增模糊匹配项另测。
        completion.catalogue.retain(|command| {
            matches!(command.name.as_str(), "/task" | "/taskdep")
        });
        let len = completion.candidates(&editor).len();
        assert_eq!(len, 2);
        completion.navigate(-1, len);
        assert_eq!(completion.selected, 1);
        completion.accept(&mut editor);
        assert_eq!(editor.text, "/taskdep ");
        assert!(completion.candidates(&editor).is_empty());
    }

    #[test]
    fn parameter_selection_follows_a_shrinking_and_empty_source() {
        use crate::command_syntax::Entity;
        let mut editor = Editor::default();
        editor.insert("/assign ");
        let mut completion = Completion {
            catalogue: builtins(),
            values: vec![
                (Entity::Task, "1".into(), "first".into()),
                (Entity::Task, "2".into(), "second".into()),
            ],
            ..Default::default()
        };
        assert_eq!(completion.candidates(&editor).len(), 2);
        completion.navigate(1, 2);
        completion.navigate(1, 2);
        assert_eq!(completion.selected, 1);

        completion.values.pop();
        assert_eq!(completion.candidates(&editor).len(), 1);
        assert_eq!(completion.selected, 0);
        completion.accept(&mut editor);
        assert_eq!(editor.text, "/assign 1 ");

        // 同一文本的源归零，也必须清除主动选择，不能让 Enter 沿用旧菜单。
        editor.text = "/assign ".into();
        editor.cursor = editor.text.len();
        completion.candidates(&editor);
        completion.navigate(1, 1);
        completion.values.clear();
        assert!(completion.candidates(&editor).is_empty());
        assert_eq!(completion.selected, 0);
        assert!(!completion.active);
    }
}
