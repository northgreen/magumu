//! 独立Agent工具JSON边缘；旧角色名称与结构化专属声明共用类型入口。
use super::{CreateAgentRequest, RoleChoice};
use crate::{Error, Result};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    name: String,
    role: Value,
    model: String,
    workspace: String,
}

pub(crate) fn parse_tool(args: Value) -> Result<CreateAgentRequest> {
    let input: Input = serde_json::from_value(args)
        .map_err(|error| Error::InvalidArguments(error.to_string()))?;
    let role = match input.role {
        Value::String(name) => RoleChoice::Existing { name },
        value => serde_json::from_value(value)
            .map_err(|error| Error::InvalidArguments(error.to_string()))?,
    };
    Ok(CreateAgentRequest {
        name: input.name,
        role,
        model: input.model,
        workspace: std::path::PathBuf::from(input.workspace).into(),
    })
}

fn record(fields: Value) -> Value {
    let required = fields
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    json!({
        "type": "object",
        "properties": fields,
        "required": required,
        "additionalProperties": false
    })
}

pub(crate) fn tool_schema() -> Value {
    let names = json!({
        "type": "array",
        "items": {"type": "string", "minLength": 1}
    });
    let dedicated = record(json!({
        "name": {"type": "string", "minLength": 1, "maxLength": 128},
        "system_prompt": {
            "type": "string", "minLength": 1, "maxLength": 2097152
        },
        "tools": names,
        "capabilities": names,
        "write": {"type": "boolean"},
        "execute": {"type": "boolean"},
        "manage": {"type": "boolean"},
        "confirm_write": {"type": "boolean"}
    }));
    let mut schema = record(json!({
        "name": {"type": "string", "minLength": 1, "maxLength": 128},
        "role": {"oneOf": [
            {"type": "string", "minLength": 1},
            record(json!({
                "kind": {"const": "Existing", "type": "string"},
                "value": record(json!({
                    "name": {"type": "string", "minLength": 1}
                }))
            })),
            record(json!({
                "kind": {"const": "Dedicated", "type": "string"},
                "value": dedicated
            }))
        ]},
        "model": {"type": "string"},
        "workspace": {"type": "string"}
    }));
    schema["$schema"] = json!("https://json-schema.org/draft/2020-12/schema");
    schema
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn dedicated_declaration_matches_runtime_schema(
            name in "[a-z]{1,24}", prompt in "[a-z一-龥]{1,40}",
        ) {
            let args = json!({
                "name": name,
                "role": {"kind": "Dedicated", "value": {
                    "name": name,
                    "system_prompt": prompt,
                    "tools": ["tools.list"],
                    "capabilities": [],
                    "write": false,
                    "execute": false,
                    "manage": false,
                    "confirm_write": true
                }},
                "model": "child",
                "workspace": "/"
            });
            let schema = tool_schema();
            prop_assert!(crate::schema::validate(&schema, &args).is_ok());
            prop_assert!(parse_tool(args.clone()).is_ok());
            let mut bad = args.clone();
            bad["role"]["value"]["caller"] = json!(name);
            prop_assert!(crate::schema::validate(&schema, &bad).is_err());
            prop_assert!(parse_tool(bad).is_err());
        }
    }
}
