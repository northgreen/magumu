//! 语言运行时的开放契约；工厂与业务实例分开归属，不依赖提供者重激活
use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
#[cfg(test)]
mod contract_tests {
    use super::*;
    #[test]
    fn generated_backend_and_factory_keep_the_existing_sdk_contracts() {
        let factory_id = InterfaceId {
            namespace: "composition".into(),
            name: "language_factory".into(),
            major: 1,
        };
        let factory = Contract {
            interface: factory_id.clone(),
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "instantiate".into(),
                Method {
                    arguments: vec![Shape::Dynamic],
                    output: Shape::Dynamic,
                },
            )]),
        };
        let backend = Contract {
            interface: InterfaceId {
                namespace: "composition".into(),
                name: "backend_6c7561".into(),
                major: 3,
            },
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
                        output: Shape::Object(factory_id),
                    },
                ),
            ]),
        };
        assert_eq!(
            factory_contract().fingerprint().unwrap(),
            factory.fingerprint().unwrap()
        );
        assert_eq!(
            contract("lua", 3).fingerprint().unwrap(),
            backend.fingerprint().unwrap()
        );
    }
}
/// 语言发现协议的类型化转接器；外部运行时仍可通过稳定ABI提供相同协议
pub struct BackendInterface {
    delegate: BackendInterfaceClient,
}
#[component_interface(namespace = "composition", name = "backend_template", version = 1)]
impl BackendInterface {
    pub async fn describe(&self, caller: GuestContext) -> Result<String> {
        self.delegate.in_context(caller).describe().await
    }
    pub async fn prepare(
        &self,
        caller: GuestContext,
        input: String,
    ) -> Result<ObjectRef<FactoryInterface>> {
        self.delegate.in_context(caller).prepare(input).await
    }
}
impl BackendInterface {
    pub fn from_object(
        object: Object,
        context: GuestContext,
        identity: InterfaceId,
    ) -> Result<Self> {
        Ok(Self {
            delegate: BackendInterfaceClient::new_at(object, context, identity)?,
        })
    }
}
/// 工厂实例化载荷包含运行时内核能力，保留v1的Dynamic参数和结果
pub struct FactoryInterface {
    delegate: FactoryInterfaceClient,
}
#[component_interface(namespace = "composition", name = "language_factory", version = 1)]
impl FactoryInterface {
    pub async fn instantiate(&self, caller: GuestContext, input: Value) -> Result<Value> {
        self.delegate.in_context(caller).instantiate(input).await
    }
}
impl FactoryInterface {
    pub fn from_object(object: Object, context: GuestContext) -> Result<Self> {
        Ok(Self {
            delegate: FactoryInterfaceClient::new(object, context)?,
        })
    }
}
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
    BackendInterface::contract_at(identity(name, version))
}
pub fn factory_contract() -> Contract {
    FactoryInterface::contract()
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
