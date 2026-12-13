//! 默认键位的纯声明源；动作身份由提供者声明，实际匹配与执行不在此发生
use super::{Binding, Config, Hydra, Mode};
use std::collections::BTreeMap;
fn bindings(pairs: &[(&str, &str)]) -> Vec<Binding> {
    pairs
        .iter()
        .map(|(key, action)| Binding::action(&[*key], action))
        .collect()
}
pub fn defaults() -> Config {
    let mut global = bindings(&[
        ("Ctrl+d", "ui.quit"),
        ("Ctrl+]", "ui.terminal.escape"),
        // Crossterm decodes the legacy Ctrl+] byte (0x1d) as Ctrl+5.
        ("Ctrl+5", "ui.terminal.escape"),
        ("Alt+t", "ui.terminal.open"),
        ("Alt+Enter", "ui.terminal.enter"),
        ("Alt+Delete", "ui.terminal.close"),
        ("Alt+m", "ui.mouse.toggle"),
        ("Ctrl+c", "ui.cancel"),
        ("Esc", "ui.escape"),
        ("Alt+1", "ui.view.agents"),
        ("Alt+2", "ui.view.tasks"),
        ("Alt+3", "ui.view.inbox"),
        ("Alt+4", "ui.view.runtime"),
        ("Alt+Up", "ui.agent.previous"),
        ("Alt+Down", "ui.agent.next"),
        ("F5", "ui.detail.tools"),
        ("F6", "ui.detail.diff"),
        ("F7", "ui.detail.summary"),
        ("F8", "ui.detail.prompt"),
        ("F9", "ui.detail.palette"),
        ("Alt+x", "ui.command.panel"),
        ("Alt+Right", "ui.buffer.next"),
        ("Alt+Left", "ui.buffer.previous"),
    ]);
    for (key, action) in [
        ("v", "ui.window.vsplit"),
        ("s", "ui.window.split"),
        ("w", "ui.window.next"),
        ("c", "ui.window.close"),
        ("f", "ui.window.float"),
        ("t", "ui.tab.new"),
        ("n", "ui.tab.next"),
        ("p", "ui.tab.previous"),
        ("i", "ui.focus_editor"),
        ("m", "ui.detail.modal_inbox"),
    ] {
        global.push(Binding::action(&["Ctrl+w", key], action));
    }
    global.push(Binding {
        keys: vec!["Ctrl+w".into(), "Space".into()],
        hydra: Some("windows".into()),
        ..Binding::default()
    });
    let browse = bindings(&[
        ("v", "output.visual"),
        ("V", "output.lines"),
        ("j", "ui.select.down"),
        ("k", "ui.select.up"),
        ("Up", "ui.select.up"),
        ("Down", "ui.select.down"),
        ("PageUp", "ui.scroll.page_up"),
        ("PageDown", "ui.scroll.page_down"),
        ("Home", "ui.scroll.top"),
        ("End", "ui.scroll.bottom"),
        ("i", "ui.focus_editor"),
        ("/", "ui.command.start"),
        (":", "ui.command.panel"),
    ]);
    let mut edit = bindings(&[
        ("Enter", "edit.submit"),
        ("Alt+Enter", "edit.newline"),
        ("Alt+v", "edit.paste_image"),
        ("Alt+Backspace", "edit.remove_image"),
        ("Backspace", "edit.backspace"),
        ("Delete", "edit.delete"),
        ("Left", "edit.left"),
        ("Right", "edit.right"),
        ("Home", "edit.home"),
        ("End", "edit.end"),
        ("Up", "edit.up"),
        ("Down", "edit.down"),
        ("Ctrl+p", "edit.history.previous"),
        ("Ctrl+n", "edit.history.next"),
        ("Tab", "edit.complete"),
        ("PageUp", "ui.scroll.page_up"),
        ("PageDown", "ui.scroll.page_down"),
    ]);
    edit.push(Binding::action(&["Ctrl+x", "Ctrl+e"], "edit.external"));
    let modes = BTreeMap::from([
        (
            "group_browse".into(),
            Mode {
                input: Some(super::InputBehavior::Ignore),
                extends: vec!["browse".into()],
                bindings: bindings(&[
                    ("Enter", "group.open"),
                    ("Up", "group.up"),
                    ("Down", "group.down"),
                    ("k", "group.up"),
                    ("j", "group.down"),
                    ("i", "group.input"),
                    ("n", "group.create"),
                    ("m", "group.members"),
                    ("p", "group.pause"),
                    ("e", "group.rename"),
                    ("t", "group.task"),
                    ("r", "group.reply"),
                    ("a", "group.roles"),
                    ("@", "group.mention"),
                    ("o", "group.route"),
                    ("b", "group.retry"),
                    ("T", "group.tasks"),
                    ("g", "group.member_group"),
                ]),
            },
        ),
        (
            "group_edit".into(),
            Mode {
                input: Some(super::InputBehavior::Text),
                extends: vec!["edit".into()],
                bindings: bindings(&[
                    ("Enter", "group.submit"),
                    ("Ctrl+g", "group.mention"),
                ]),
            },
        ),
        (
            "group_form".into(),
            Mode {
                input: Some(super::InputBehavior::Text),
                extends: vec!["edit".into()],
                bindings: bindings(&[
                    ("Enter", "group.submit"),
                    ("Tab", "group.field.next"),
                    ("Shift+Tab", "group.field.previous"),
                    ("Up", "group.pick.up"),
                    ("Down", "group.pick.down"),
                    ("Space", "group.pick.toggle"),
                    ("Ctrl+r", "group.refresh"),
                ]),
            },
        ),
        (
            "keymap".into(),
            Mode {
                input: Some(super::InputBehavior::Palette),
                extends: vec![],
                bindings: bindings(&[
                    ("Enter", "keymap.details"),
                    ("Esc", "keymap.back"),
                    ("Backspace", "keymap.backspace"),
                    ("Up", "ui.select.up"),
                    ("Down", "ui.select.down"),
                    ("PageUp", "ui.scroll.page_up"),
                    ("PageDown", "ui.scroll.page_down"),
                ]),
            },
        ),
        (
            "output_visual".into(),
            Mode {
                extends: vec![],
                input: Some(super::InputBehavior::Ignore),
                bindings: bindings(&[
                    ("h", "output.left"),
                    ("Left", "output.left"),
                    ("l", "output.right"),
                    ("Right", "output.right"),
                    ("k", "output.up"),
                    ("Up", "output.up"),
                    ("j", "output.down"),
                    ("Down", "output.down"),
                    ("Home", "output.home"),
                    ("End", "output.end"),
                    ("y", "output.copy"),
                    ("Y", "output.source"),
                    ("Esc", "output.clear"),
                ]),
            },
        ),
        (
            "vim".into(),
            Mode {
                extends: vec![],
                bindings: {
                    let mut vim = edit.clone();
                    vim.extend(bindings(&[
                        ("Alt+y", "edit.copy"),
                        ("Alt+p", "edit.paste"),
                        ("Ctrl+s", "edit.submit"),
                    ]));
                    vim
                },
                input: Some(super::InputBehavior::Text),
            },
        ),
        (
            "browse".into(),
            Mode {
                extends: vec![],
                bindings: browse,
                input: Some(super::InputBehavior::Ignore),
            },
        ),
        (
            "edit".into(),
            Mode {
                extends: vec![],
                bindings: edit,
                input: Some(super::InputBehavior::Text),
            },
        ),
        (
            "tasks".into(),
            Mode {
                input: None,
                extends: vec!["browse".into()],
                bindings: bindings(&[
                    ("a", "agent.task.accept"),
                    ("s", "agent.task.start"),
                    ("Enter", "agent.task.details"),
                    ("p", "agent.task.pause"),
                    ("r", "agent.task.resume"),
                    ("x", "agent.task.cancel"),
                ]),
            },
        ),
        (
            "inbox".into(),
            Mode {
                input: None,
                extends: vec!["browse".into()],
                bindings: bindings(&[
                    ("y", "agent.approval.allow"),
                    ("n", "agent.approval.deny"),
                ]),
            },
        ),
        (
            "palette".into(),
            Mode {
                input: Some(super::InputBehavior::Palette),
                // 搜索字符属于筛选文本，不能继承i/v/j等正文浏览快捷键。
                extends: vec![],
                bindings: bindings(&[
                    ("Enter", "palette.submit"),
                    ("Tab", "palette.complete"),
                    ("Backspace", "palette.backspace"),
                    ("Up", "palette.up"),
                    ("Down", "palette.down"),
                    ("PageUp", "ui.scroll.page_up"),
                    ("PageDown", "ui.scroll.page_down"),
                ]),
            },
        ),
        (
            "candidates".into(),
            Mode {
                input: None,
                extends: vec![],
                bindings: bindings(&[
                    ("Up", "candidate.up"),
                    ("Down", "candidate.down"),
                    ("Enter", "candidate.submit"),
                    ("Tab", "candidate.accept"),
                    ("Esc", "candidate.dismiss"),
                ]),
            },
        ),
        (
            "buffers".into(),
            Mode {
                input: Some(super::InputBehavior::Palette),
                extends: vec![],
                bindings: bindings(&[
                    ("Enter", "buffers.open"),
                    ("Delete", "buffers.close"),
                    ("Backspace", "buffers.backspace"),
                    ("Up", "ui.select.up"),
                    ("Down", "ui.select.down"),
                    ("PageUp", "ui.scroll.page_up"),
                    ("PageDown", "ui.scroll.page_down"),
                ]),
            },
        ),
    ]);
    let heads = [
        ("w", "ui.window.next", "下一个窗口"),
        ("v", "ui.window.vsplit", "左右分割"),
        ("s", "ui.window.split", "上下分割"),
        ("f", "ui.window.float", "浮动/平铺"),
        ("n", "ui.tab.next", "下个Tab"),
        ("p", "ui.tab.previous", "上个Tab"),
        ("i", "ui.focus_editor", "返回输入"),
    ]
    .into_iter()
    .map(|(key, action, hint)| {
        let mut binding = Binding::action(&[key], action);
        binding.hint = hint.into();
        binding.after = Some(if key == "i" { "exit" } else { "stay" }.into());
        binding
    })
    .collect();
    Config {
        version: 1,
        prefix_timeout_ms: None,
        scroll: None,
        stop_escalation_ms: None,
        which_key: None,
        global,
        modes,
        buffers: vec![super::BufferRule {
            buffer: "builtin.keymap".into(),
            mode: Some("keymap".into()),
            minor_modes: vec![],
            bindings: vec![],
        }],
        hydras: BTreeMap::from([(
            "windows".into(),
            Hydra {
                title: "窗口".into(),
                scope: "desktop".into(),
                heads,
                unknown: "exit_consume".into(),
                timeout_ms: None,
            },
        )]),
    }
}
