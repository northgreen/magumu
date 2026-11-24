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

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.command.description", version = 2)]
/// 目录中的拥有型命令描述；名称与generation共同固定候选目标
pub struct SlashCommand {
    /// 含前导斜杠的唯一命令词
    pub name: String,
    /// 参数语法展示，不是解析器或权限声明
    pub usage: String,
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
    pub name: &'static str,
    pub usage: &'static str,
    pub description: &'static str,
}
macro_rules! commands {
    ($(($name:literal, $usage:literal, $description:literal)),* $(,)?) => {
        pub(crate) const COMMANDS: &[CommandTemplate] = &[
            $(CommandTemplate {
                name: $name,
                usage: $usage,
                description: $description,
            }),*
        ];
    };
}
commands![
    (
        "/yolo",
        "[on|off|status] [--agent ID|--workspace]",
        "开关自动批准，默认当前agent"
    ),
    (
        "/approve",
        "[--agent ID|--workspace] add TOOL REGEX | list | remove ID | clear",
        "管理按工具参数JSON匹配的自动批准正则"
    ),
    ("/keymap", "", "查看当前有效Keymap定义"),
    (
        "/theme",
        "list|select NAME|reload|snapshot|group NAME",
        "主题选择、重载与来源"
    ),
    ("/describe-key", "KEY", "解释按键，不执行动作"),
    ("/vsplit", "", "左右分割当前窗口，共享 Buffer"),
    ("/split", "", "上下分割当前窗口，共享 Buffer"),
    ("/float", "", "当前窗口切换平铺或浮动"),
    ("/close", "", "关闭当前窗口，保留 Buffer"),
    ("/tabnew", "", "新建 Tab 展示当前 Buffer"),
    ("/tabnext", "", "切换到下一个 Tab"),
    ("/tabprev", "", "切换到上一个 Tab"),
    ("/buffers", "", "查看 Buffer 和 Window 身份"),
    ("/buffer", "BufferID", "切换当前窗口展示的 Buffer"),
    ("/window", "WindowID", "切换窗口焦点"),
    ("/agent", "名称 角色 [模型] [工作区]", "创建 agent"),
    ("/task", "任务文本 | 验收条件", "创建未分配任务"),
    ("/taskdep", "依赖任务ID 任务文本", "创建依赖任务"),
    ("/assign", "任务ID agentID", "分配任务"),
    ("/pause", "任务ID", "请求暂停任务"),
    ("/resume", "任务ID", "恢复已暂停任务"),
    ("/cancel", "任务ID", "取消任务及子任务"),
    ("/handoff", "任务ID agentID", "交接任务执行权"),
    ("/accept", "任务ID", "验收任务结果"),
    ("/rework", "任务ID 返工要求", "退回任务返工"),
    ("/answer", "请求ID allow|deny|回答文本", "回答授权或提问"),
    ("/send", "agentID 消息文本", "向其他 agent 发消息"),
    ("/model", "模型别名", "切换当前 agent 的模型"),
    ("/stop", "agentID", "停用 agent 并取消其任务"),
    ("/start", "agentID", "启用 agent"),
    ("/worktree", "目标路径", "创建独立版本管理工作区"),
    ("/role", "角色.json", "加载或更新角色配置"),
    ("/load", "工具.json", "加载 Lua 工具定义"),
    ("/unload", "工具名称", "卸载动态工具"),
    ("/compress", "", "压缩当前 agent 的上下文"),
    (
        "/inspect",
        "context [--page N] [-- 临时正文]",
        "只读检视即将发送的统一上下文"
    ),
    ("/rebuild", "", "停用摘要并从原始历史重建"),
    (
        "/ctx-flush",
        "",
        "保留原文和摘要，下一请求集中物化并应用待回收项"
    ),
    ("/help", "", "显示命令帮助"),
    ("/quit", "", "关闭运行时并退出"),
];
/// 构造尚未注册的描述；真正的generation由命令目录分配
pub(crate) fn builtins() -> Vec<SlashCommand> {
    COMMANDS
        .iter()
        .map(|command| SlashCommand {
            name: command.name.into(),
            usage: command.usage.into(),
            description: command.description.into(),
            shortcut: None,
            generation: 0,
        })
        .collect()
}

/// 候选只覆盖首个命令词；参数、多行内容和行中编辑不抢占输入
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Completion {
    pub projection: Option<CandidateProjection>,
    pub catalogue: Vec<SlashCommand>,
    query: String,
    pub selected: usize,
    dismissed: bool,
}
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct CandidateProjection {
    pub text: String,
    pub cursor: usize,
    pub commands: Vec<SlashCommand>,
}
impl Completion {
    pub fn candidates(&mut self, editor: &Editor) -> Vec<SlashCommand> {
        if self.query != editor.text {
            self.query.clone_from(&editor.text);
            self.selected = 0;
            self.dismissed = false;
        }
        if self.dismissed
            || editor.cursor != editor.text.len()
            || !editor.text.starts_with('/')
            || editor.text.chars().any(char::is_whitespace)
        {
            return vec![];
        }
        let candidates = if let Some(projection) = &self.projection {
            if projection.text != editor.text || projection.cursor != editor.cursor {
                return vec![];
            }
            projection
                .commands
                .iter()
                .filter(|command| {
                    self.catalogue.iter().any(|current| {
                        current.name == command.name && current.generation == command.generation
                    })
                })
                .cloned()
                .collect::<Vec<_>>()
        } else {
            self.catalogue
                .iter()
                .filter(|command| command.name.starts_with(&editor.text))
                .cloned()
                .collect::<Vec<_>>()
        };
        self.selected = self.selected.min(candidates.len().saturating_sub(1));
        candidates
    }
    pub fn dismiss(&mut self) {
        self.dismissed = true;
    }
    pub fn navigate(&mut self, delta: isize, len: usize) {
        if len > 0 {
            self.selected = (self.selected as isize + delta).rem_euclid(len as isize) as usize;
        }
    }
    pub fn accept(&mut self, editor: &mut Editor) {
        let candidates = self.candidates(editor);
        if let Some(command) = candidates.get(self.selected) {
            // 补全不执行；空格让后续 Enter 明确进入提交路径
            editor.text = format!("{} ", command.name);
            editor.cursor = editor.text.len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filtering_and_dismissal_follow_the_current_query() {
        let mut editor = Editor::default();
        let mut completion = Completion {
            catalogue: builtins(),
            ..Default::default()
        };
        editor.insert("/");
        assert_eq!(completion.candidates(&editor).len(), COMMANDS.len());
        editor.insert("mo");
        assert_eq!(completion.candidates(&editor)[0].name, "/model");
        completion.dismiss();
        assert!(completion.candidates(&editor).is_empty());
        editor.insert("d");
        assert_eq!(completion.candidates(&editor)[0].name, "/model");
        editor.insert(" main");
        assert!(completion.candidates(&editor).is_empty());
    }
    #[test]
    fn unknown_commands_multiline_and_midline_edits_do_not_complete() {
        for text in ["普通文本", "/unknown", "/model main", "/model\n", " /model"] {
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
        let len = completion.candidates(&editor).len();
        assert_eq!(len, 2);
        completion.navigate(-1, len);
        assert_eq!(completion.selected, 1);
        completion.accept(&mut editor);
        assert_eq!(editor.text, "/taskdep ");
        assert!(completion.candidates(&editor).is_empty());
    }
}
