//! Schema在注册时编译一次；查询复用标准校验器，不重复构造契约或序列化字符串。
use crate::{Error, ErrorKind, Result, documentation};
use composition_compat::{ComponentValue, Data};
use schemars::{JsonSchema, generate::SchemaSettings};
use serde::de::DeserializeOwned;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::Arc;

/// 首版配置与编辑器共同使用的明确Schema方言。
pub const DRAFT: &str = "http://json-schema.org/draft-07/schema#";

/// 组件发布的配置声明；Schema本身包含所有字段说明，不另存文档模型。
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "configuration.definition", version = 1)]
pub struct Definition {
    /// 稳定配置段名称，不等同于文件挂载位置或实例身份。
    pub id: String,
    /// 自包含JSON Schema；只允许纯数据，不允许能力对象。
    pub schema: Data,
}
impl Definition {
    /// 从serde表现形式与Rust文档生成Draft-07 Schema，不执行组件初始化。
    pub fn typed<T: JsonSchema>(id: impl Into<String>) -> Result<Self> {
        let schema = SchemaSettings::draft07()
            .into_generator()
            .into_root_schema_for::<T>();
        let value = serde_json::to_value(schema).map_err(|_| {
            Error::at(ErrorKind::InvalidSchema, "", "", "schema-serialization")
        })?;
        Self::new(id, value)
    }
    /// 接受外置语言或静态声明中的自然JSON Schema，不做字符串编解码。
    pub fn new(id: impl Into<String>, schema: Value) -> Result<Self> {
        let id = id.into();
        if id.is_empty()
            || id.len() > 128
            || !id.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || b"._-".contains(&byte)
            })
        {
            return Err(Error::at(
                ErrorKind::InvalidIdentity,
                "",
                "",
                "definition-id",
            ));
        }
        let schema = Data::from_json(schema).map_err(|_| {
            Error::at(ErrorKind::InvalidSchema, &id, "", "schema-data")
        })?;
        Ok(Self { id, schema })
    }
    /// 编译并检查文档/示例；无效声明不会进入有效目录。
    pub fn compile(&self) -> Result<CompiledDefinition> {
        // 经过FFI反序列化的定义也必须重复检查身份，不能只信任Rust构造器。
        let json = self.schema.clone().into_json().map_err(|_| {
            Error::at(ErrorKind::InvalidSchema, &self.id, "", "schema-data")
        })?;
        let checked = Self::new(self.id.clone(), json.clone())?;
        let id = checked.id;
        let bytes = serde_json::to_vec(&json).map_err(|_| {
            Error::at(ErrorKind::InvalidSchema, &id, "", "schema-serialization")
        })?;
        let fingerprint = format!("{:x}", Sha256::digest(&bytes));
        if let Some(compiled) = crate::compilation::find(&id, &fingerprint) {
            return Ok(compiled);
        }
        let compiled = crate::startup_compilation::compile(
            &id,
            &fingerprint,
            bytes.len(),
            || compile_schema(id.clone(), json, fingerprint.clone()),
        )?;
        crate::compilation::insert(bytes.len(), &compiled);
        Ok(compiled)
    }
}

/// 通过注册检查的不可变定义；可在多个快照中共享编译结果。
#[derive(Clone)]
pub struct CompiledDefinition {
    pub(super) id: String,
    pub(super) program: Arc<CompiledSchema>,
}

/// 与定义身份无关的完整、受检 Schema 及其纯校验程序。
pub(super) struct CompiledSchema {
    schema: Arc<Value>,
    validator: jsonschema::Validator,
    pub(super) fingerprint: String,
}
impl CompiledDefinition {
    /// 从当前冻结Schema取得文件层合成策略，不重新编译或复制整个Schema。
    pub fn merge_policy(&self) -> crate::MergePolicy {
        crate::MergePolicy {
            schema: self.program.schema.clone(),
        }
    }
    /// 返回声明名称，不含配置实例值。
    pub fn id(&self) -> &str {
        &self.id
    }
    /// 同一声明的内容指纹包含文档，改变说明也会使导出缓存失效。
    pub fn fingerprint(&self) -> &str {
        &self.program.fingerprint
    }
    /// 原始Schema供离线导出和文档视图使用，不导出当前配置值。
    pub fn schema(&self) -> &Value {
        &self.program.schema
    }
    /// 校验实例，错误只包含指针和约束位置，不格式化原始值。
    pub fn validate(&self, value: &Value) -> Result<()> {
        if let Some(error) = self.program.validator.iter_errors(value).next() {
            let mut pointer = error.instance_path().to_string();
            // additionalProperties 的实例位置是父对象，文本诊断应指向实际未知键。
            if let jsonschema::error::ValidationErrorKind::AdditionalProperties { unexpected } =
                error.kind()
                && let Some(key) = unexpected.first()
            {
                pointer.push('/');
                pointer.push_str(&key.replace('~', "~0").replace('/', "~1"));
            }
            // jsonschema 0.63 的无属性对象优化将 additionalProperties:false
            // 表达为父对象上的 FalseSchema；使用实际对象恢复未知键身份。
            if matches!(
                error.kind(),
                jsonschema::error::ValidationErrorKind::FalseSchema
            ) && error
                .schema_path()
                .to_string()
                .ends_with("/additionalProperties")
                && let Some(object) =
                    value.pointer(&pointer).and_then(Value::as_object)
                && let Some(key) = object.keys().next()
            {
                pointer.push('/');
                pointer.push_str(&key.replace('~', "~0").replace('/', "~1"));
            }
            return Err(Error::at(
                ErrorKind::InvalidValue,
                &self.id,
                &pointer,
                &error.schema_path().to_string(),
            ));
        }
        Ok(())
    }
    /// 先校验再反序列化；默认值由实际serde定义处理，不擅自解释Schema.default。
    pub fn decode<T: DeserializeOwned>(&self, value: Value) -> Result<T> {
        self.validate(&value)?;
        serde_json::from_value(value).map_err(|_| {
            Error::at(ErrorKind::InvalidValue, &self.id, "", "typed-decode")
        })
    }
}

/// 冷编译完整 Schema，成功检查说明、默认值与示例后才发布纯程序。
fn compile_schema(
    id: String,
    json: Value,
    fingerprint: String,
) -> Result<CompiledDefinition> {
    documentation::check_structure(&id, &json)?;
    let patterns = jsonschema::PatternCache::new();
    let validator = jsonschema::draft7::options()
        .should_validate_formats(true)
        .with_pattern_cache(patterns.clone())
        .build(&json)
        .map_err(|_| {
            Error::at(ErrorKind::InvalidSchema, &id, "", "schema-compilation")
        })?;
    documentation::check_examples(&id, &json, patterns)?;
    Ok(CompiledDefinition {
        id,
        program: Arc::new(CompiledSchema {
            schema: Arc::new(json),
            validator,
            fingerprint,
        }),
    })
}
