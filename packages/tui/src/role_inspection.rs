//! 角色声明与合成来源排版；导航复用只读工具目录的窗口状态。
use crate::scene::text::{Line, Style};
use crate::tool_inspection::{Catalog, Key, Row, safe};
use composition_compat::Data;
use magumu_session_api::capability::Member;
use magumu_session_api::role_inspection::{InspectedRole, RoleInspection};
use magumu_session_api::tool_inspection::ToolInspection;
use magumu_session_api::{Error, Result};

pub(crate) fn catalog(
    report: RoleInspection,
    tools: ToolInspection,
) -> Result<Catalog> {
    let directory = crate::tool_inspection::catalog(tools)?;
    project(report, directory)
}

fn project(report: RoleInspection, directory: Catalog) -> Result<Catalog> {
    let mut rows = Vec::new();
    for name in &report.roots {
        let role = report
            .roles
            .iter()
            .find(|role| &role.name == name)
            .ok_or_else(|| Error::Protocol(format!("缺少角色入口：{name}")))?;
        rows.push(role_row(role, &report.current_role)?);
    }
    let root_len = rows.len();
    for role in &report.roles {
        if !report.roots.contains(&role.name) {
            rows.push(role_row(role, &report.current_role)?);
        }
    }
    for role in &report.roles {
        append_directory(&mut rows, role, &directory);
    }
    let mode = format!("{:?}", report.mode).to_lowercase();
    Ok(Catalog {
        agent: report.agent,
        revision: report.revision,
        title: safe(&format!(
            "INSPECT ROLES · {mode} · 当前角色 {} · revision {}",
            report.current_role, report.revision,
        )),
        rows,
        root_len,
    })
}

fn role_row(role: &InspectedRole, current: &str) -> Result<Row> {
    let builtin = if role.builtin { " · 内置根" } else { "" };
    let active = if role.name == current {
        " · 当前"
    } else {
        ""
    };
    let mut members = role
        .lineage
        .iter()
        .filter(|name| *name != &role.name)
        .map(|name| Key::Role(name.clone()))
        .collect::<Vec<_>>();
    members.extend(
        role_members(role)
            .into_iter()
            .map(|member| Key::RoleMember(role.name.clone(), member)),
    );
    Ok(Row::new(
        Key::Role(role.name.clone()),
        &format!("角色 {}", role.name),
        &format!("{}{builtin}{active}", role.mode),
        &format!("继承链 {}", role.lineage.join(" → ")),
        detail(role)?,
        Some(members),
    ))
}

fn detail(role: &InspectedRole) -> Result<String> {
    let parent = role.parent.as_deref().unwrap_or("无（内置根）");
    let mut text = format!(
        "目标角色 {}\n一、继承链\n{}\nparent={} · mode={}\n",
        role.name,
        role.lineage.join(" → "),
        parent,
        role.mode,
    );
    if role.mode == "replace" {
        text.push_str("replace：从 blank 空白默认值开始；父图仅保留身份链。\n");
    }
    text.push_str("二、本层声明（缺省与显式值分列）\n");
    for field in &role.declaration {
        let value = match &field.value {
            None => "缺省（未填写）".into(),
            Some(value) => {
                let json = value.clone().into_json().map_err(|error| {
                    Error::Protocol(format!(
                        "角色声明字段 {}：{error}",
                        field.field
                    ))
                })?;
                format!("显式 {}", serde_json::to_string(&json)?)
            }
        };
        text.push_str(&format!("{} = {value}\n", field.field));
    }
    text.push_str("三、最终生效值\n");
    text.push_str(&serde_json::to_string_pretty(&role.effective)?);
    text.push_str("\n字段 / 工具 / 组 / Rule.id 来源\n");
    for source in &role.sources {
        text.push_str(&format!(
            "{}{} ← {} ({})\n",
            source.field,
            item(&source.item),
            source.role,
            source.kind
        ));
    }
    text.push_str("覆盖 / 清空 / 停用记录\n");
    for change in &role.changes {
        let operation = match change.operation.as_str() {
            "reset" => "空白重置",
            "set" => "设置",
            "add" => "添加",
            "override" => "覆盖",
            "clear" => "清空",
            "disable" => "停用",
            other => other,
        };
        text.push_str(&format!(
            "{}{} ← {} · {operation} ({})\n",
            change.field,
            item(&change.item),
            change.role,
            change.operation
        ));
    }
    text.push_str(concat!(
        "↓选择祖先角色或工具/组 · Enter下钻 · Esc返回\n",
        "工具目录来自当前 Agent 的 all 只读报告；目录启用状态与目标角色独立。",
    ));
    Ok(text)
}
fn item(value: &Option<String>) -> String {
    value
        .as_ref()
        .map(|value| format!("[{value}]"))
        .unwrap_or_default()
}

fn role_members(role: &InspectedRole) -> Vec<Member> {
    let mut members = Vec::new();
    for (field, names) in [
        ("tools", &role.effective.tools),
        ("disabled_tools", &role.effective.disabled_tools),
        ("capabilities", &role.effective.capabilities),
        (
            "disabled_capabilities",
            &role.effective.disabled_capabilities,
        ),
    ] {
        for name in names {
            push_member(&mut members, field, name.clone());
        }
    }
    for field in &role.declaration {
        if !matches!(
            field.field.as_str(),
            "tools"
                | "disabled_tools"
                | "capabilities"
                | "disabled_capabilities"
        ) {
            continue;
        }
        if let Some(Data::List(values)) = &field.value {
            for value in values {
                if let Data::String(name) = value {
                    push_member(&mut members, &field.field, name.clone());
                }
            }
        }
    }
    members
}
fn push_member(members: &mut Vec<Member>, field: &str, name: String) {
    let member = if field.ends_with("tools") {
        Member::Tool(name)
    } else {
        Member::Capability(name)
    };
    if !members.contains(&member) {
        members.push(member);
    }
}

fn append_directory(
    rows: &mut Vec<Row>,
    role: &InspectedRole,
    tools: &Catalog,
) {
    let mut pending = role_members(role);
    let mut cursor = 0;
    while cursor < pending.len() {
        let member = pending[cursor].clone();
        cursor += 1;
        let key = Key::Member(member.clone());
        let source = tools.rows.iter().find(|row| row.key == key);
        let context = format!(
            "目标角色 {} · 工具目录 Agent {} · all\n\
             目录中的 enabled/selected/权限仅描述该 Agent；目标角色见有效值。\n",
            role.name, tools.agent,
        );
        let fallback = Row::new(
            key,
            &format!("声明成员 {member:?}"),
            "缺少声明",
            "当前已注册目录没有该成员的声明；保持原始身份。",
            "当前已注册目录没有该成员的声明；保持原始身份。".into(),
            None,
        );
        let source = source.unwrap_or(&fallback);
        let children = source.members.clone();
        let children = children.map(|children| {
            children
                .into_iter()
                .filter_map(|key| match key {
                    Key::Member(member) => {
                        if !pending.contains(&member) {
                            pending.push(member.clone());
                        }
                        Some(Key::RoleMember(role.name.clone(), member))
                    }
                    _ => None,
                })
                .collect()
        });
        let mut row = Row::new(
            Key::RoleMember(role.name.clone(), member),
            &source.name,
            &source.status,
            &source.summary,
            format!("{context}{}", source.detail),
            children,
        );
        row.detail_lines = source.detail_lines.as_ref().map(|detail| {
            let mut lines = context
                .lines()
                .map(|text| Line::styled(safe(text), Style::group("ui.muted")))
                .collect::<Vec<_>>();
            lines.push(Line::default());
            lines.extend(detail.clone());
            lines
        });
        rows.push(row);
    }
}

#[cfg(test)]
mod tests;
