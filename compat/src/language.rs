//! 语言运行时的开放契约；工厂与业务实例分开归属，不依赖提供者重激活
use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
pub fn identity(name: &str, version: u32) -> InterfaceId {
    InterfaceId {
        namespace: "composition".into(),
        name: format!(
            "backend_{}",
            name.as_bytes()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        ),
        major: version,
    }
}
pub fn contract(name: &str, version: u32) -> Contract {
    Contract {
        interface: identity(name, version),
        types: BTreeMap::new(),
        methods: BTreeMap::from([
            (
                "describe".into(),
                Method {
                    arguments: vec![],
                    output: Shape::String,
                },
            ),
            (
                "prepare".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::Object(factory_contract().interface),
                },
            ),
        ]),
    }
}
pub fn factory_contract() -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "composition".into(),
            name: "language_factory".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "instantiate".into(),
            Method {
                arguments: vec![Shape::Dynamic],
                output: Shape::Dynamic,
            },
        )]),
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub instructions: Option<u64>,
    pub wall_time_ms: Option<u64>,
    pub memory_bytes: Option<usize>,
    #[serde(default)]
    pub restricted_globals: bool,
    #[serde(default)]
    pub no_stdout: bool,
}
impl Limits {
    pub fn tool() -> Self {
        Self {
            instructions: Some(2_000_000),
            wall_time_ms: Some(2000),
            memory_bytes: Some(16 * 1024 * 1024),
            restricted_globals: true,
            no_stdout: true,
        }
    }
    pub fn validate(&self) -> Result<()> {
        if self.instructions == Some(0)
            || self.wall_time_ms.is_some_and(|v| v == 0 || v > 86_400_000)
            || self.memory_bytes.is_some_and(|v| v < 1024)
        {
            return Err(Error::InvalidDefinition("语言执行限制无效".into()));
        }
        Ok(())
    }
    pub fn required(&self) -> BTreeSet<String> {
        [
            ("instructions", self.instructions.is_some()),
            ("wall_time_ms", self.wall_time_ms.is_some()),
            ("memory_bytes", self.memory_bytes.is_some()),
            ("restricted_globals", self.restricted_globals),
            ("no_stdout", self.no_stdout),
        ]
        .into_iter()
        .filter(|(_, on)| *on)
        .map(|(name, _)| name.into())
        .collect()
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Description {
    pub name: String,
    pub limits: BTreeSet<String>,
    pub options: Shape,
}
impl Description {
    pub fn validate(&self) -> Result<()> {
        if self.name.is_empty()
            || self.name.len() > 100
            || !self
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err(Error::InvalidDefinition("语言描述身份无效".into()));
        }
        self.schema().validate()
    }
    fn schema(&self) -> Contract {
        Contract {
            interface: identity(&self.name, 1),
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "options".into(),
                Method {
                    arguments: vec![self.options.clone()],
                    output: Shape::Null,
                },
            )]),
        }
    }
    pub fn check(&self, request: &Prepare) -> Result<()> {
        request.limits.validate()?;
        if !request.limits.required().is_subset(&self.limits) {
            return Err(Error::InvalidDefinition(
                "语言后端不支持宿主要求的执行限制".into(),
            ));
        }
        self.validate()?;
        let check = self.schema();
        check.check_arguments(
            "options",
            &[json_decode(
                &serde_json::to_string(&request.options)
                    .map_err(|e| Error::InvalidDefinition(e.to_string()))?,
            )?],
        )
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prepare {
    pub name: String,
    pub source: String,
    pub options: serde_json::Value,
    pub limits: Limits,
}
impl Prepare {
    pub fn validate(&self) -> Result<()> {
        self.limits.validate()?;
        if self.name.is_empty()
            || self.name.len() > 256
            || self.source.len() > 2 * 1024 * 1024
            || !self.options.is_object()
        {
            return Err(Error::InvalidDefinition("无效语言源码、名称或选项".into()));
        }
        Ok(())
    }
}
/// 把语言生成的能力绑定到业务激活，避免运行时代次长期存活使旧业务句柄仍可调用
pub fn bind_value(executor: &LocalExecutor, owner: GuestContext, value: Value) -> Result<Value> {
    Ok(match value {
        Value::Object(object) => {
            let original = object.clone();
            let ex = executor.clone();
            let binding = owner.clone();
            Value::Object(
                Object::export(
                    executor,
                    owner,
                    object.contract().clone(),
                    move |caller, method, args| {
                        let object = object.clone();
                        let ex = ex.clone();
                        let binding = binding.clone();
                        Box::pin(async move {
                            let args = args
                                .into_iter()
                                .map(|v| bind_value(&ex, binding.clone(), v))
                                .collect::<Result<_>>()?;
                            let value = object.invoke(&caller, &method, args).await?;
                            Ok(Effect::read(bind_value(&ex, binding, value)?))
                        })
                    },
                )?
                .inherit_origin(&original),
            )
        }
        Value::Handle(endpoint) => {
            let ex = executor.clone();
            Value::Handle(executor.endpoint(move |caller, input| {
                let endpoint = endpoint.clone();
                let ex = ex.clone();
                let owner = owner.clone();
                Box::pin(async move {
                    let _lease =
                        if caller.core.is_cleanup() && caller.identity() == owner.identity() {
                            None
                        } else {
                            Some(owner.pin_installed().await?)
                        };
                    let value = caller
                        .invoke(endpoint, bind_value(&ex, owner.clone(), input)?)
                        .await?;
                    Ok(Effect::read(bind_value(&ex, owner, value)?))
                })
            })?)
        }
        Value::List(values) => Value::List(
            values
                .into_iter()
                .map(|v| bind_value(executor, owner.clone(), v))
                .collect::<Result<_>>()?,
        ),
        Value::Map(values) => Value::Map(
            values
                .into_iter()
                .map(|(k, v)| Ok((k, bind_value(executor, owner.clone(), v)?)))
                .collect::<Result<_>>()?,
        ),
        Value::Record { type_name, fields } => Value::Record {
            type_name,
            fields: fields
                .into_iter()
                .map(|(k, v)| Ok((k, bind_value(executor, owner.clone(), v)?)))
                .collect::<Result<_>>()?,
        },
        Value::Variant {
            type_name,
            case,
            value,
        } => Value::Variant {
            type_name,
            case,
            value: Box::new(bind_value(executor, owner, *value)?),
        },
        other => other,
    })
}
