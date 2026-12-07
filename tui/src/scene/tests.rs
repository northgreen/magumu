//! 验证节点批次原子性、当前声明复核和不安全载荷拒绝
use super::*;
use highlight::*;
use ratatui::style::{Color, Modifier};
use serde_json::json;
use std::collections::BTreeSet;
fn text(id: u64, value: &str) -> Node {
    Node {
        id,
        click: None,
        highlight: Some("sample.text".into()),
        geometry: Geometry::default(),
        content: Content::Text {
            runs: vec![Run {
                groups: vec![],
                text: value.into(),
                highlight: None,
            }],
            overflow: Overflow::Wrap,
        },
    }
}
fn groups() -> BTreeSet<String> {
    BTreeSet::from(["sample.text".into()])
}
#[test]
fn cached_nodes_still_check_current_declarations_and_changed_payloads() {
    let mut tree = Tree::default();
    tree.apply(
        Batch {
            revision: 0,
            edits: vec![
                Edit::Put {
                    node: text(1, "safe"),
                },
                Edit::Root { id: 1 },
            ],
        },
        &groups(),
    )
    .unwrap();
    // 同一个不可变节点命中局部缓存，也必须拒绝已撤销的高亮声明
    assert!(
        tree.apply(
            Batch {
                revision: 1,
                edits: vec![]
            },
            &BTreeSet::new()
        )
        .is_err()
    );
    assert_eq!(tree.revision(), 1);
    let mut branch = tree.clone();
    assert!(
        branch
            .apply(
                Batch {
                    revision: 1,
                    edits: vec![Edit::Put {
                        node: text(1, "unsafe\u{1b}[31m")
                    }]
                },
                &groups()
            )
            .is_err()
    );
    // 失败分支与父快照共享缓存不代表共享业务状态或跳过新载荷校验
    tree.apply(
        Batch {
            revision: 1,
            edits: vec![],
        },
        &groups(),
    )
    .unwrap();
    assert_eq!(tree.text(), "safe");
    assert_eq!(tree.revision(), 2);
}
#[test]
fn every_composed_run_group_must_be_declared_and_composition_is_bounded() {
    let mut node = text(1, "composed");
    let Content::Text { runs, .. } = &mut node.content else {
        unreachable!()
    };
    runs[0].groups = vec!["text.bold".into(), "text.italic".into()];
    let batch = Batch {
        revision: 0,
        edits: vec![Edit::Put { node: node.clone() }, Edit::Root { id: 1 }],
    };
    let mut tree = Tree::default();
    assert!(tree.apply(batch.clone(), &groups()).is_err());
    let mut declared = groups();
    declared.extend(["text.bold".into(), "text.italic".into()]);
    tree.apply(batch, &declared).unwrap();
    let rows = flow::rows(tree.node(1).unwrap(), 80).unwrap();
    assert_eq!(
        rows[0].fragments[0].groups,
        vec!["text.bold", "text.italic"]
    );
    let Content::Text { runs, .. } = &mut node.content else {
        unreachable!()
    };
    runs[0].groups = vec!["text.bold".into(); 17];
    assert!(
        tree.apply(
            Batch {
                revision: 1,
                edits: vec![Edit::Put { node }]
            },
            &declared
        )
        .is_err()
    );
    assert_eq!(tree.revision(), 1);
}
fn initial() -> Tree {
    let mut tree = Tree::default();
    tree.apply(
        Batch {
            revision: 0,
            edits: vec![
                Edit::Put {
                    node: text(1, "你好"),
                },
                Edit::Root { id: 1 },
            ],
        },
        &groups(),
    )
    .unwrap();
    tree
}
#[test]
fn declarations_cannot_supply_colors_and_nodes_cannot_inline_styles() {
    assert!(
        serde_json::from_value::<Declaration>(
            json!({"name":"sample.text","purpose":"正文","foreground":"red"})
        )
        .is_err()
    );
    let node = serde_json::to_value(text(1, "x")).unwrap();
    let mut invalid = node.clone();
    invalid["style"] = json!({"foreground":"red"});
    assert!(serde_json::from_value::<Node>(invalid).is_err());
    let mut tree = Tree::default();
    assert!(
        tree.apply(
            Batch {
                revision: 0,
                edits: vec![
                    Edit::Put { node: text(1, "x") },
                    Edit::Root { id: 1 }
                ]
            },
            &BTreeSet::new()
        )
        .is_err()
    );
    assert!(tree.is_empty());
    assert_eq!(tree.revision(), 0);
}
#[test]
fn batch_failure_is_atomic_and_only_changed_ancestors_are_dirty() {
    let mut tree = initial();
    let old = tree.node(1).unwrap().clone();
    assert!(
        tree.apply(
            Batch {
                revision: 1,
                edits: vec![
                    Edit::Put {
                        node: text(1, "changed")
                    },
                    Edit::Root { id: 99 }
                ]
            },
            &groups()
        )
        .is_err()
    );
    assert!(std::sync::Arc::ptr_eq(tree.node(1).unwrap(), &old));
    assert_eq!(tree.revision(), 1);
    let root = Node {
        id: 3,
        click: None,
        highlight: None,
        geometry: Geometry::default(),
        content: Content::Row {
            children: vec![1, 2],
            gap: 1,
        },
    };
    tree.apply(
        Batch {
            revision: 1,
            edits: vec![
                Edit::Put {
                    node: text(2, "stable"),
                },
                Edit::Put { node: root },
                Edit::Root { id: 3 },
            ],
        },
        &groups(),
    )
    .unwrap();
    let stable = tree.node(2).unwrap().clone();
    let commit = tree
        .apply(
            Batch {
                revision: 2,
                edits: vec![Edit::Put {
                    node: text(1, "new"),
                }],
            },
            &groups(),
        )
        .unwrap();
    assert_eq!(commit.dirty, BTreeSet::from([1, 3]));
    assert!(std::sync::Arc::ptr_eq(tree.node(2).unwrap(), &stable));
    assert!(
        tree.apply(
            Batch {
                revision: 2,
                edits: vec![]
            },
            &groups()
        )
        .is_err()
    );
}
#[test]
fn invalid_graphs_control_sequences_and_recycled_ids_are_rejected() {
    let mut tree = initial();
    let cyclic = Node {
        id: 2,
        click: None,
        highlight: None,
        geometry: Geometry::default(),
        content: Content::Column {
            children: vec![1, 2],
            gap: 0,
        },
    };
    assert!(
        tree.apply(
            Batch {
                revision: 1,
                edits: vec![Edit::Put { node: cyclic }, Edit::Root { id: 2 }]
            },
            &groups()
        )
        .is_err()
    );
    assert!(
        tree.apply(
            Batch {
                revision: 1,
                edits: vec![Edit::Put {
                    node: text(1, "\u{1b}[31m")
                }]
            },
            &groups()
        )
        .is_err()
    );
    assert!(
        tree.apply(
            Batch {
                revision: 1,
                edits: vec![Edit::Put {
                    node: text(2, "orphan")
                }]
            },
            &groups()
        )
        .is_err()
    );
    tree.apply(
        Batch {
            revision: 1,
            edits: vec![Edit::Clear],
        },
        &groups(),
    )
    .unwrap();
    assert!(tree.is_empty());
    assert!(
        tree.apply(
            Batch {
                revision: 2,
                edits: vec![
                    Edit::Put {
                        node: text(1, "reused")
                    },
                    Edit::Root { id: 1 }
                ]
            },
            &groups()
        )
        .is_err()
    );
}
#[test]
fn independent_theme_resolves_palette_links_and_reports_unassigned_groups() {
    let theme: Theme = serde_json::from_value(json!({
        "palette": {"accent": "#76d7b4"},
        "groups": {
            "sample.text": {"kind": "link", "group": "base"},
            "base": {
                "kind": "style",
                "foreground": "accent",
                "add": ["bold"],
            },
        },
    }))
    .unwrap();
    let resolved = theme.compile(8).unwrap();
    assert_eq!(
        resolved.style("sample.text").fg,
        Some(Color::Rgb(118, 215, 180))
    );
    assert!(
        resolved
            .style("sample.text")
            .add_modifier
            .contains(Modifier::BOLD)
    );
    let mut tree = initial();
    let revision = tree.revision();
    let node = tree.node(1).unwrap().clone();
    let _new = Theme::default().compile(9).unwrap();
    assert_eq!(tree.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(tree.node(1).unwrap(), &node));
    let declaration = Declaration {
        name: "unassigned".into(),
        purpose: "没有配色".into(),
    };
    assert_eq!(resolved.unassigned([&declaration]), vec!["unassigned"]);
    tree.apply(
        Batch {
            revision,
            edits: vec![Edit::Put {
                node: text(1, "still semantic"),
            }],
        },
        &groups(),
    )
    .unwrap();
}
#[test]
fn invalid_theme_never_becomes_a_resolved_snapshot() {
    for value in [
        json!({"groups":{"a":{"kind":"link","group":"b"},"b":{"kind":"link","group":"a"}}}),
        json!({"groups":{"a":{"kind":"link","group":"missing"}}}),
        json!({"groups":{"a":{"kind":"style","foreground":"not-a-color"}}}),
        json!({"groups":{"a":{"kind":"style","add":["bold"],"remove":["bold"]}}}),
    ] {
        let theme: Theme = serde_json::from_value(value).unwrap();
        assert!(theme.compile(1).is_err());
    }
}
