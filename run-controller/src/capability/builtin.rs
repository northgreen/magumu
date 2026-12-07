//! 精确名称的内置分组，权限位与字段授权由执行链独立裁剪。
use super::{Definition, Member};
pub(super) fn definitions() -> Vec<Definition> {
    [
        ("read", "文件读取", vec!["fs.read", "fs.list", "fs.search"]),
        ("write", "工作区修改", vec!["fs.patch"]),
        ("execute", "进程执行", vec!["process.exec"]),
        (
            "collaboration",
            "多主体协作",
            vec![
                "agent.send",
                "group.read",
                "group.send",
                "group.manage",
                "agent.ask",
                "agent.create",
                "agent.delegate",
                "agent.handoff",
            ],
        ),
        (
            "recovery",
            "上下文恢复",
            vec!["history.read", "ctx_search", "ctx_expand", "ctx_reduce"],
        ),
        ("knowledge", "项目知识", vec!["ctx_memory", "ctx_note"]),
        (
            "components",
            "组件管理",
            vec!["component.load", "component.retire"],
        ),
        (
            "resources",
            "资源管理",
            vec![
                "resource.request",
                "resource.status",
                "resource.extend",
                "resource.release",
            ],
        ),
        (
            "directory",
            "当前主体工具目录",
            vec!["tools.list", "tools.capabilities"],
        ),
    ]
    .into_iter()
    .map(|(name, description, tools)| Definition {
        name: format!("builtin.{name}"),
        description: description.into(),
        members: tools
            .into_iter()
            .map(|name| Member::Tool(name.into()))
            .collect(),
    })
    .collect()
}
