//! 群工具的严格动作Schema与单次类型化解码。
use crate::collaboration::Action;
use crate::{Error, Permission, Result, ToolSpec};
use serde_json::{Value, json};

pub(crate) fn specs() -> Vec<ToolSpec> {
    vec![
        spec(
            "group.read",
            READ_DESCRIPTION,
            Permission::Read,
            read_schema(),
        ),
        spec(
            "group.send",
            SEND_DESCRIPTION,
            Permission::Read,
            send_schema(),
        ),
        spec(
            "group.manage",
            MANAGE_DESCRIPTION,
            Permission::Manage,
            manage_schema(),
        ),
    ]
}

fn spec(
    name: &str,
    description: &str,
    permission: Permission,
    mut input: Value,
) -> ToolSpec {
    input["$schema"] = json!("https://json-schema.org/draft/2020-12/schema");
    ToolSpec {
        name: name.into(),
        description: description.into(),
        input,
        output: json!({"type": "object"}),
        generation: 0,
        permission,
        parallel: false,
        default_policy: None,
    }
}

pub(crate) fn parse(name: &str, args: Value) -> Result<Action> {
    let action: Action = serde_json::from_value(args).map_err(|error| {
        Error::InvalidArguments(format!("群工具参数解析失败：{error}"))
    })?;
    let allowed = matches!(
        (name, &action),
        ("group.read", Action::Read { .. })
            | (
                "group.send",
                Action::Post { .. }
                    | Action::Acknowledge { .. }
                    | Action::Route { .. }
            )
            | (
                "group.manage",
                Action::Create { .. }
                    | Action::UpsertMember { .. }
                    | Action::RemoveMember { .. }
                    | Action::SetMemberGroup { .. }
                    | Action::Pause { .. }
                    | Action::Retry { .. }
                    | Action::SetAutomaticRoles { .. }
                    | Action::CreateTask { .. }
                    | Action::ControlTask { .. }
            )
    );
    if !allowed {
        return Err(Error::PermissionDenied(format!(
            "工具 {name} 无权执行该群动作"
        )));
    }
    Ok(action)
}

#[cfg(test)]
#[path = "collaboration/tool_tests.rs"]
mod tests;

fn object(properties: Value) -> Value {
    let required: Vec<_> = properties
        .as_object()
        .expect("群工具 Schema 属性须为对象")
        .keys()
        .cloned()
        .collect();
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false
    })
}

fn variant(kind: &str, properties: Value) -> Value {
    object(json!({
        "kind": {"type": "string", "const": kind},
        "value": object(properties)
    }))
}

fn id_schema() -> Value {
    json!({"type": "integer", "minimum": 1})
}

fn revision_schema() -> Value {
    json!({"type": "integer", "minimum": 0})
}

fn name_schema() -> Value {
    json!({"type": "string", "minLength": 1, "maxLength": 128})
}

fn nullable_id_schema() -> Value {
    json!({"oneOf": [id_schema(), {"type": "null"}]})
}

fn array(items: Value) -> Value {
    json!({"type": "array", "items": items})
}

fn read_schema() -> Value {
    variant(
        "Read",
        json!({
            "group": id_schema(),
            "after": nullable_id_schema(),
            "limit": {"type": "integer", "minimum": 1, "maximum": 200}
        }),
    )
}

fn send_schema() -> Value {
    json!({"type": "object", "oneOf": [
        variant("Route", json!({
            "group": id_schema(),
            "message": id_schema(),
            "revision": revision_schema(),
            "routing_revision": revision_schema(),
            "mentions": array(mention_schema())
        })),
        variant("Post", json!({
            "group": id_schema(),
            "text": {"type": "string", "maxLength": 1_048_576},
            "blocks": array(block_schema()),
            "mentions": array(mention_schema()),
            "reply_to": nullable_id_schema()
        })),
        variant("Acknowledge", json!({
            "group": id_schema(),
            "message": id_schema()
        }))
    ]})
}

fn manage_schema() -> Value {
    json!({"type": "object", "oneOf": [
        variant("SetAutomaticRoles", json!({
            "group": id_schema(),
            "revision": revision_schema(),
            "rules": array(object(json!({
                "role": name_schema(),
                "interests": array(name_schema())
            })))
        })),
        variant("CreateTask", json!({
            "group": id_schema(),
            "source": id_schema(),
            "title": {"type": "string", "minLength": 1},
            "acceptance": {"type": "string", "minLength": 1},
            "budget": task_budget_schema(),
            "dependencies": array(id_schema()),
            "assignee": nullable_id_schema(),
            "reviewer": nullable_id_schema(),
            "start": {"type": "boolean"}
        })),
        variant("ControlTask", json!({
            "group": id_schema(),
            "task": id_schema(),
            "revision": revision_schema(),
            "operation": {"oneOf": [
                variant("Assign", json!({"agent": id_schema()})),
                {"type": "object", "properties": {
                    "kind": {"enum": ["Start", "Pause", "Resume", "Cancel", "Accept"]}
                }, "required": ["kind"], "additionalProperties": false}
            ]}
        })),
        create_schema(),
        variant("UpsertMember", json!({
            "group": id_schema(),
            "revision": revision_schema(),
            "member": member_schema()
        })),
        variant("RemoveMember", json!({
            "group": id_schema(),
            "revision": revision_schema(),
            "agent": id_schema()
        })),
        variant("SetMemberGroup", json!({
            "group": id_schema(),
            "revision": revision_schema(),
            "name": name_schema(),
            "agents": array(id_schema())
        })),
        variant("Pause", json!({
            "group": id_schema(),
            "revision": revision_schema(),
            "paused": {"type": "boolean"}
        })),
        variant("Retry", json!({
            "group": id_schema(),
            "message": id_schema(),
            "agent": id_schema()
        }))
    ]})
}

/// 保留预算单源字段与范围；Rust整数宽度提示无需作为工具format约束。
fn task_budget_schema() -> Value {
    let mut schema =
        serde_json::to_value(schemars::schema_for!(crate::TaskBudget))
            .expect("任务预算声明可编码");
    if let Some(properties) = schema["properties"].as_object_mut() {
        for property in properties.values_mut() {
            property.as_object_mut().unwrap().remove("format");
        }
    }
    schema
}

fn create_schema() -> Value {
    variant(
        "Create",
        json!({
            "name": name_schema(),
            "coordinator": id_schema(),
            "members": array(id_schema()),
            "budget": object(json!({
                "max_hops": {"type": "integer", "minimum": 1, "maximum": 64},
                "max_deliveries": {"type": "integer", "minimum": 1, "maximum": 4096}
            }))
        }),
    )
}

fn member_schema() -> Value {
    object(json!({
        "agent": id_schema(),
        "manager": {"type": "boolean"},
        "explicit": {"type": "boolean"},
        "automatic": {"type": "boolean"},
        "interests": array(json!({"type": "string"}))
    }))
}

fn mention_schema() -> Value {
    json!({"oneOf": [
        variant("Agent", json!({"agent": id_schema()})),
        variant("MemberGroup", json!({"name": name_schema()}))
    ]})
}

fn block_schema() -> Value {
    json!({"oneOf": [
        object(json!({
            "type": {"type": "string", "const": "text"},
            "text": {"type": "string"}
        })),
        object(json!({
            "type": {"type": "string", "const": "image"},
            "image": image_schema()
        }))
    ]})
}

fn image_schema() -> Value {
    object(json!({
        "digest": {"type": "string"},
        "mime": {"type": "string"},
        "width": {"type": "integer", "minimum": 0, "maximum": u32::MAX},
        "height": {"type": "integer", "minimum": 0, "maximum": u32::MAX},
        "bytes": {"type": "integer", "minimum": 0, "maximum": u64::MAX},
        "source": {"type": "string"}
    }))
}

const READ_DESCRIPTION: &str = r#"按接受顺序读取群历史，仅允许 Read。
参数采用 kind/value 结构，所有字段须提供；after 为排他游标，首次读取填 null。
身份由宿主签发，禁止传入 caller/from。limit 范围为 1..200。
完整例子：
{
  "kind": "Read",
  "value": {
    "group": 1,
    "after": null,
    "limit": 50
  }
}"#;

const SEND_DESCRIPTION: &str = r#"发送群消息或确认处理，仅允许 Post/Acknowledge。
参数采用 kind/value 结构，所有字段须提供；身份由宿主签发，禁止传入 caller/from。
blocks 为有序 text/image 块，图片引用须来自受管附件；空集合填 []，无回复填 null。
mentions 采用 kind/value 结构，支持 Agent 与 MemberGroup。动作按调用顺序执行。
完整发送例子（图片元数据使用已导入附件的实际值）：
{
  "kind": "Post",
  "value": {
    "group": 1,
    "text": "请协作检查",
    "blocks": [
      {
        "type": "text",
        "text": "附件说明"
      },
      {
        "type": "image",
        "image": {
          "digest": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
          "mime": "image/png",
          "width": 64,
          "height": 64,
          "bytes": 256,
          "source": "示意图"
        }
      }
    ],
    "mentions": [
      {
        "kind": "Agent",
        "value": {
          "agent": 2
        }
      },
      {
        "kind": "MemberGroup",
        "value": {
          "name": "检查组"
        }
      }
    ],
    "reply_to": null
  }
}
完整确认例子：
{
  "kind": "Acknowledge",
  "value": {
    "group": 1,
    "message": 3
  }
}"#;

const MANAGE_DESCRIPTION: &str = r#"管理协作组，仅允许 Create/UpsertMember/RemoveMember/SetMemberGroup/Pause。
参数采用 kind/value 结构，所有字段须提供；身份由宿主签发，禁止传入 caller/from。
已有群组操作须携带当前 revision；创建预算 max_hops 为 1..64，max_deliveries 为 1..4096。
完整创建例子：
{
  "kind": "Create",
  "value": {
    "name": "协作组",
    "coordinator": 1,
    "members": [1, 2],
    "budget": {
      "max_hops": 8,
      "max_deliveries": 64
    }
  }
}
完整成员更新例子：
{
  "kind": "UpsertMember",
  "value": {
    "group": 1,
    "revision": 0,
    "member": {
      "agent": 2,
      "manager": false,
      "explicit": true,
      "automatic": false,
      "interests": ["检查"]
    }
  }
}
完整移除例子：
{
  "kind": "RemoveMember",
  "value": {
    "group": 1,
    "revision": 1,
    "agent": 2
  }
}
完整具名集合例子：
{
  "kind": "SetMemberGroup",
  "value": {
    "group": 1,
    "revision": 2,
    "name": "检查组",
    "agents": [1]
  }
}
完整暂停例子：
{
  "kind": "Pause",
  "value": {
    "group": 1,
    "revision": 3,
    "paused": true
  }
}"#;
