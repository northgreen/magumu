//! 内置命令语法声明；执行和候选均不从usage字符串反解析
use crate::command_syntax::{
    ArgumentKind as K, ArgumentSpec as A, CommandSyntax as S, Entity as E,
    OptionPlacement, OptionSpec, PathBase, Route,
};
fn literal(value: &str) -> A {
    A::required(value, K::Literal(value.into()))
}
fn entity(id: &str, entity: E) -> A {
    A::required(id, K::Entity(entity))
}
fn raw(id: &str) -> A {
    A::required(id, K::RawTail { attachments: false })
}
fn values(id: &str, values: &[&str]) -> A {
    A::required(id, K::Enum(values.iter().map(|v| (*v).into()).collect()))
}
fn route(arguments: Vec<A>) -> Route {
    Route {
        arguments,
        ..Default::default()
    }
}
/// 所有默认提供者的声明；未知命令必须自行提供语法
pub(super) fn builtin(name: &str) -> S {
    if name == "/task" {
        return magumu_session_api::command_syntax::task::syntax();
    }
    let arguments = match name {
        "/interject" => vec![raw("用户正文")],
        "/btw" => vec![raw("旁路问题").optional()],
        "/withdraw" => vec![
            A::required(
                "ID",
                K::Integer {
                    min: 1,
                    max: u64::MAX,
                },
            )
            .optional(),
        ],
        "/inputs" => vec![
            A::required(
                "ID",
                K::Integer {
                    min: 1,
                    max: u64::MAX,
                },
            )
            .optional(),
        ],
        "/input-edit" => vec![
            A::required(
                "ID",
                K::Integer {
                    min: 1,
                    max: u64::MAX,
                },
            ),
            raw("用户正文"),
        ],
        "/ctx" => vec![
            values("操作", &["memory", "note", "search", "expand", "reduce"]),
            raw("JSON参数"),
        ],
        "/inspect" => {
            return S {
                routes: vec![
                    Route {
                        arguments: vec![
                            literal("context"),
                            literal("--").optional(),
                            raw("临时正文").optional(),
                        ],
                        options: vec![OptionSpec {
                            name: "--page".into(),
                            value: Some(A::required(
                                "N",
                                K::Integer {
                                    min: 1,
                                    max: u64::MAX,
                                },
                            )),
                            repeatable: false,
                            exclusive_group: None,
                        }],
                        placement: OptionPlacement::Anywhere,
                    },
                    route(vec![
                        literal("tools"),
                        values("范围", &["enabled", "all"]).optional(),
                    ]),
                    route(vec![
                        literal("roles"),
                        values("范围", &["current", "all"]).optional(),
                    ]),
                    route(vec![literal("instructions")]),
                    route(vec![literal("instructions"), literal("reload")]),
                    route(vec![literal("network")]),
                    route(vec![
                        literal("network"),
                        literal("list"),
                        A::required(
                            "after",
                            K::Integer {
                                min: 0,
                                max: u64::MAX,
                            },
                        )
                        .optional(),
                    ]),
                    route(vec![
                        literal("network"),
                        literal("body"),
                        A::required(
                            "request",
                            K::Integer {
                                min: 1,
                                max: u64::MAX,
                            },
                        ),
                        A::required(
                            "part",
                            K::Integer {
                                min: 0,
                                max: u32::MAX as u64,
                            },
                        )
                        .optional(),
                    ]),
                    route(vec![
                        literal("network"),
                        literal("export"),
                        A::required(
                            "request",
                            K::Integer {
                                min: 1,
                                max: u64::MAX,
                            },
                        ),
                        A::required(
                            "destination",
                            K::Path {
                                base: PathBase::Cwd,
                                directories: false,
                                extensions: vec![],
                            },
                        ),
                    ]),
                ],
            };
        }
        "/theme" => {
            return S {
                routes: vec![
                    Route::default(),
                    route(vec![literal("list")]),
                    route(vec![literal("select"), entity("主题", E::Theme)]),
                    route(vec![literal("reload")]),
                    route(vec![literal("snapshot")]),
                    route(vec![
                        literal("group"),
                        entity("高亮组", E::HighlightGroup),
                    ]),
                ],
            };
        }
        "/agent" => vec![
            A::required("名称", K::Text),
            entity("角色", E::Role).optional(),
            entity("模型", E::Model).optional(),
            path("工作区", true).optional(),
        ],
        "/model" => {
            return S {
                routes: vec![
                    route(vec![
                        literal("default"),
                        entity("默认模型", E::Model).optional(),
                    ]),
                    route(vec![entity("模型别名", E::Model)]),
                ],
            };
        }
        "/thinking" => {
            let levels = ["off", "minimal", "low", "medium", "high", "inherit"];
            return S {
                routes: vec![
                    Route::default(),
                    route(vec![
                        literal("default"),
                        values("等级", &levels).optional(),
                    ]),
                    route(vec![values("等级", &levels)]),
                ],
            };
        }
        "/assign" | "/handoff" => {
            vec![entity("任务ID", E::Task), entity("agentID", E::Agent)]
        }
        "/pause" | "/resume" | "/cancel" | "/accept" => {
            vec![entity("任务ID", E::Task)]
        }
        "/taskdep" => vec![entity("依赖任务ID", E::Task), raw("任务文本")],
        "/new-task" => vec![raw("目标|验收标准")],
        "/inspect-task" => vec![entity("任务ID", E::Task)],
        "/run-task" => vec![entity("任务ID", E::Task)],
        "/dependencies" => vec![entity("任务ID", E::Task), raw("依赖ID或none")],
        "/split-task" => vec![entity("任务ID", E::Task), raw("子图JSON")],
        "/stop-task" => vec![
            entity("任务ID", E::Task),
            values("类别", &["blocked", "failed"]),
            raw("理由|证据"),
        ],
        "/rework" => vec![entity("任务ID", E::Task), raw("返工要求")],
        "/answer" => vec![
            entity("请求ID", E::Interaction),
            A::required(
                "回答文本",
                K::RawSuggestions {
                    source: E::InteractionAnswer,
                },
            ),
        ],
        "/send" => vec![entity("agentID", E::Agent), raw("消息文本")],
        "/stop" | "/start" => vec![entity("agentID", E::Agent)],
        "/worktree" => vec![path("目标路径", true)],
        "/role" | "/load" => vec![path("配置.json", false)],
        "/unload" => vec![entity("工具名称", E::Tool)],
        "/describe-key" => vec![raw("KEY")],
        "/keymap" => vec![literal("export").optional()],
        "/editor" => {
            return S {
                routes: vec![
                    Route::default(),
                    route(vec![literal("draft")]),
                    route(vec![literal("role"), entity("角色", E::Role)]),
                ],
            };
        }
        "/which-key" => {
            vec![values("状态", &["on", "off", "toggle"]).optional()]
        }
        _ => vec![],
    };
    S::sequence(arguments)
}
fn path(id: &str, directories: bool) -> A {
    A::required(
        id,
        K::Path {
            base: PathBase::Cwd,
            directories,
            extensions: if directories {
                vec![]
            } else {
                vec!["json".into()]
            },
        },
    )
}
