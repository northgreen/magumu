//! 文档门禁区分用户声明、同对象追加约束和纯谓词。
use composition_config::{Definition, ErrorKind};
use serde_json::{Value, json};

#[test]
fn contains_fields_and_property_name_references_are_not_outside_the_document_gate()
 {
    let missing = json!({
        "description":"列表", "type":"array", "contains":{
            "type":"object", "properties":{"value":{"type":"string"}}
        }
    });
    assert!(
        Definition::new("test.contains", missing)
            .unwrap()
            .compile()
            .is_err()
    );
    let remote = json!({
        "description":"映射", "type":"object",
        "propertyNames":{"$ref":"https://invalid.example/key.schema.json"}
    });
    assert!(
        Definition::new("test.keys", remote)
            .unwrap()
            .compile()
            .is_err()
    );
}

#[test]
fn property_name_predicates_need_no_duplicate_description_but_defaults_are_checked()
 {
    let mut schema = json!({
        "description":"键是小写字母的映射。", "type":"object",
        "propertyNames":{"type":"string", "pattern":"^[a-z]+$"}
    });
    assert!(
        Definition::new("test.keys", schema.clone())
            .unwrap()
            .compile()
            .is_ok()
    );
    schema["propertyNames"]["default"] = json!(42);
    assert!(
        Definition::new("test.keys", schema)
            .unwrap()
            .compile()
            .is_err()
    );
}

fn compile(schema: Value) -> Result<(), ErrorKind> {
    Definition::new("example.documentation", schema)
        .and_then(|definition| definition.compile())
        .map(|_| ())
        .map_err(|error| error.kind)
}

#[test]
fn predicates_reuse_the_declared_field_without_duplicate_documentation() {
    assert_eq!(
        compile(json!({
            "description": "配置", "type": "object",
            "properties": {"mode": {"description": "模式"}},
            "if": {"properties": {"mode": {"const": "fast"}}}
        })),
        Ok(())
    );
}

#[test]
fn conditional_limits_reuse_the_same_object_field_documentation() {
    assert_eq!(
        compile(json!({
            "description": "配置", "type": "object",
            "properties": {"n": {"description": "数量"}},
            "then": {"properties": {"n": {"minimum": 1}}}
        })),
        Ok(())
    );
}

#[test]
fn documented_conditions_still_enforce_instance_constraints() {
    let compiled = Definition::new(
        "example.conditional",
        json!({
            "description": "配置", "type": "object",
            "properties": {
                "mode": {"description": "模式", "type": "string"},
                "n": {"description": "数量", "type": "integer"}
            },
            "if": {"properties": {"mode": {"const": "fast"}}},
            "then": {"properties": {"n": {"minimum": 1}}},
            "else": {"properties": {"n": {"maximum": 0}}}
        }),
    )
    .unwrap()
    .compile()
    .unwrap();
    assert!(compiled.validate(&json!({"mode": "fast", "n": 1})).is_ok());
    assert!(compiled.validate(&json!({"mode": "fast", "n": 0})).is_err());
    assert!(compiled.validate(&json!({"mode": "slow", "n": 0})).is_ok());
    assert!(compiled.validate(&json!({"mode": "slow", "n": 1})).is_err());
}

#[test]
fn new_conditional_fields_still_need_documentation() {
    for keyword in ["then", "else", "allOf", "anyOf", "oneOf"] {
        let mut schema = json!({"description": "配置"});
        let constraint = json!({"properties": {
            "newField": {"type": "string"}
        }});
        schema[keyword] = match keyword {
            "then" | "else" => constraint,
            _ => json!([constraint]),
        };
        assert_eq!(
            compile(schema),
            Err(ErrorKind::MissingDescription),
            "{keyword}"
        );
    }
}

#[test]
fn nested_objects_cannot_borrow_outer_field_documentation() {
    assert_eq!(
        compile(json!({
            "description": "配置",
            "properties": {
                "n": {"description": "外层数量"},
                "child": {"description": "子对象", "properties": {
                    "n": {"minimum": 1}
                }}
            }
        })),
        Err(ErrorKind::MissingDescription)
    );
}

#[test]
fn branches_cannot_borrow_each_others_documentation() {
    for keyword in ["anyOf", "oneOf"] {
        let mut schema = json!({"description": "配置"});
        schema[keyword] = json!([
            {"properties": {"n": {"description": "分支数量"}}},
            {"properties": {"n": {"minimum": 1}}}
        ]);
        assert_eq!(compile(schema), Err(ErrorKind::MissingDescription));
    }
    assert_eq!(
        compile(json!({
            "description": "配置",
            "if": {"properties": {"n": {"description": "谓词"}}},
            "then": {"properties": {"n": {"description": "条件数量"}}},
            "else": {"properties": {"n": {"minimum": 1}}}
        })),
        Err(ErrorKind::MissingDescription)
    );
}

#[test]
fn predicate_mode_follows_keywords_not_field_names() {
    for keyword in ["if", "not"] {
        let mut schema = json!({"description": "配置"});
        schema[keyword] = json!({"properties": {
            "unknown": {"properties": {"nested": {"const": true}}}
        }});
        assert_eq!(compile(schema), Ok(()));
    }
    assert_eq!(
        compile(json!({
            "description": "配置", "properties": {
                "if": {"description": "普通字段", "properties": {
                    "unknown": {"const": true}
                }}
            }
        })),
        Err(ErrorKind::MissingDescription)
    );
}

#[test]
fn all_of_constraints_share_declarations_but_not_predicates() {
    assert_eq!(
        compile(json!({
            "description": "配置", "allOf": [
                {"properties": {"n": {"description": "数量"}}},
                {"properties": {"n": {"minimum": 1}}}
            ]
        })),
        Ok(())
    );
    assert_eq!(
        compile(json!({
            "description": "配置",
            "if": {"properties": {"n": {"description": "谓词数量"}}},
            "then": {"properties": {"n": {"minimum": 1}}}
        })),
        Err(ErrorKind::MissingDescription)
    );
}

#[test]
fn local_refs_and_nested_constraints_keep_the_object_scope() {
    assert_eq!(
        compile(json!({
            "description": "配置",
            "definitions": {"child": {
                "description": "子对象", "properties": {
                    "n": {"description": "子对象数量", "type": "integer"}
                }
            }},
            "properties": {"child": {"$ref": "#/definitions/child"}},
            "then": {"properties": {"child": {"properties": {
                "n": {"minimum": 1}
            }}}}
        })),
        Ok(())
    );
}

#[test]
fn array_items_and_recursive_refs_do_not_panic_or_borrow_outer_docs() {
    let recursive = json!({
        "description": "节点", "type": "object", "properties": {
            "children": {"description": "子节点", "type": "array",
                "items": {"$ref": "#"}}
        }, "examples": [{"children": [{"children": []}]}]
    });
    assert_eq!(compile(recursive), Ok(()));
    for items in [
        json!({"properties": {"n": {"minimum": 1}}}),
        json!([{"properties": {"n": {"minimum": 1}}}]),
    ] {
        assert_eq!(
            compile(json!({
                "description": "配置", "properties": {
                    "n": {"description": "外层数量"},
                    "children": {"description": "子节点", "items": items}
                }
            })),
            Err(ErrorKind::MissingDescription)
        );
    }
}

#[test]
fn predicate_and_repeated_constraints_still_check_examples_and_resources() {
    for keyword in ["if", "not", "then", "else"] {
        let base = json!({
            "description": "配置",
            "properties": {"n": {"description": "数量"}}
        });
        for annotation in ["default", "examples"] {
            let mut schema = base.clone();
            schema[keyword] = json!({"properties": {
                "n": {"type": "integer", "minimum": 1}
            }});
            schema[keyword]["properties"]["n"][annotation] =
                if annotation == "default" {
                    json!(0)
                } else {
                    json!([0])
                };
            assert_eq!(compile(schema), Err(ErrorKind::InvalidExample));
        }
        for constraint in [
            json!({"$ref": "https://invalid.example/schema"}),
            json!({"$ref": "#/missing"}),
            json!({"$id": "nested"}),
            json!({"$schema": "https://invalid.example/draft"}),
        ] {
            let mut schema = base.clone();
            schema[keyword] = json!({"properties": {"n": constraint}});
            assert_eq!(compile(schema), Err(ErrorKind::InvalidSchema));
        }
    }
}

#[test]
fn recursive_references_without_descriptions_do_not_pass_the_gate() {
    assert_eq!(
        compile(json!({
            "description": "配置",
            "definitions": {"cycle": {"$ref": "#/definitions/cycle"}},
            "properties": {"n": {"$ref": "#/definitions/cycle"}}
        })),
        Err(ErrorKind::MissingDescription)
    );
}

#[test]
fn deeply_nested_predicates_still_obey_resource_limits() {
    let mut predicate = json!({"const": true});
    for _ in 0..66 {
        predicate = json!({"not": predicate});
    }
    assert_eq!(
        compile(json!({"description": "配置", "if": predicate})),
        Err(ErrorKind::InvalidSchema)
    );
}
