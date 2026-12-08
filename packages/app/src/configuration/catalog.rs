//! 应用只认领启动信封；业务字段来自其所有者声明。
use super::configuration_error;
use super::{ComponentConfig, ComponentTarget};
use composition_config::{CompiledDefinition, Definition, JsonSchema};
use magumu_run_controller::Result;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// 启动信封；不包含任何组件的业务设置，修改需要重启。
#[derive(JsonSchema)]
#[schemars(crate = "composition_config::schemars")]
#[allow(dead_code)]
struct Envelope {
    /// 待发现的组件声明；设置按候选代码旁的发布物验证。
    #[serde(default)]
    #[schemars(length(max = 64))]
    components: Vec<ComponentConfig>,
}

/// 当前集合的离线声明目录；不保存任何配置值。
#[derive(Clone)]
pub struct Catalog {
    definitions: BTreeMap<String, Definition>,
    root: Value,
    adapters: BTreeMap<(String, u32), (String, String)>,
}

impl Catalog {
    /// 从各所有者构造内置集合，不从中央 Config 派生字段权威。
    pub fn builtin() -> Result<Self> {
        static BUILTIN: std::sync::OnceLock<Catalog> =
            std::sync::OnceLock::new();
        if let Some(catalog) = BUILTIN.get() {
            return Ok(catalog.clone());
        }
        let catalog = Self::build_builtin()?;
        // 内置声明不可变且只有一份；动态候选在返回副本上继续发现/合成并校验。
        let _ = BUILTIN.set(catalog.clone());
        Ok(catalog)
    }
    fn build_builtin() -> Result<Self> {
        let envelope = Definition::typed::<Envelope>("application")
            .map_err(configuration_error)?;
        let root = json!({
            "$schema": composition_config::DRAFT,
            "description": "应用配置；各字段由所属组件发布，修改需要重启。",
            "type": "object",
            "properties": {},
            "required": [],
            "additionalProperties": false,
            "definitions": {}
        });
        let mut catalog = Self {
            definitions: BTreeMap::new(),
            root,
            adapters: BTreeMap::new(),
        };
        catalog.mount(envelope, None)?;
        catalog.mount(
            Definition::typed::<
                magumu_tui::configuration::NotificationSettings,
            >("notifications")
            .map_err(configuration_error)?,
            Some("notifications"),
        )?;
        catalog.mount(
            Definition::typed::<composition_host::ExecutionSettings>(
                "execution",
            )
            .map_err(configuration_error)?,
            Some("execution"),
        )?;
        catalog.mount(
            Definition::typed::<magumu_run_controller::lsp::Settings>("lsp")
                .map_err(configuration_error)?,
            Some("lsp"),
        )?;
        catalog.mount(
            Definition::typed::<magumu_tui::embedded_terminal::Settings>(
                "terminal",
            )
            .map_err(configuration_error)?,
            Some("terminal"),
        )?;
        catalog.mount(
            Definition::typed::<magumu_document_reader::Settings>("documents")
                .map_err(configuration_error)?,
            Some("documents"),
        )?;
        catalog.mount(
            Definition::typed::<magumu_i18n::Settings>("localization")
                .map_err(configuration_error)?,
            Some("localization"),
        )?;
        catalog.mount(
            Definition::typed::<magumu_tui::external_editor::Settings>(
                "external_editor",
            )
            .map_err(configuration_error)?,
            Some("external_editor"),
        )?;
        catalog.mount(
            Definition::new(
                "images",
                magumu_tui::configuration::images_schema(),
            )
            .map_err(configuration_error)?,
            Some("images"),
        )?;
        catalog.mount(
            Definition::typed::<magumu_mcp_protocol::Settings>("mcp")
                .map_err(configuration_error)?,
            Some("mcp"),
        )?;
        catalog.mount(
            Definition::typed::<crate::sources::skills::Settings>("skills")
                .map_err(configuration_error)?,
            Some("skills"),
        )?;
        catalog.mount(
            Definition::new(
                "agent",
                magumu_run_controller::declarations::agent_schema(),
            )
            .map_err(configuration_error)?,
            None,
        )?;
        catalog.mount(
            Definition::new("theme", magumu_tui::configuration::theme_schema())
                .map_err(configuration_error)?,
            Some("theme"),
        )?;
        catalog.mount(
            Definition::new(
                "clipboard",
                magumu_tui::configuration::clipboard_schema(),
            )
            .map_err(configuration_error)?,
            Some("clipboard"),
        )?;
        catalog.mount(
            Definition::new(
                "knowledge",
                magumu_knowledge::configuration::schema(),
            )
            .map_err(configuration_error)?,
            Some("knowledge"),
        )?;
        catalog.mount(
            Definition::typed::<magumu_run_controller::network_audit::Settings>(
                "network_audit",
            )
            .map_err(configuration_error)?,
            Some("network_audit"),
        )?;
        catalog.root["properties"]["$schema"] =
            serde_json::to_value(super::schema_reference::schema(
                &mut schemars::SchemaGenerator::default(),
            ))?;
        catalog.standalone(
            Definition::new(
                "keymap",
                magumu_tui::configuration::keymap_schema(),
            )
            .map_err(configuration_error)?,
        )?;
        catalog.standalone(
            Definition::typed::<super::LaunchSettings>("startup")
                .map_err(configuration_error)?,
        )?;
        for builtin in
            magumu_run_controller::components::adapter::builtin_registry()
        {
            let descriptor = (builtin.descriptor)();
            catalog.adapter(
                builtin.name,
                builtin.major,
                descriptor.options,
                descriptor.parameters,
            )?;
        }
        Ok(catalog)
    }

    fn mount(
        &mut self,
        definition: Definition,
        field: Option<&str>,
    ) -> Result<()> {
        let compiled = definition.compile().map_err(configuration_error)?;
        let schema = compiled.schema();
        let id = definition.id.clone();
        let prefix = format!("#/definitions/{id}");
        let mut embedded = schema.clone();
        relocate(&mut embedded, &prefix);
        self.root["definitions"][&id] = embedded;
        if let Some(field) = field {
            self.root["properties"][field] = json!({"$ref": prefix});
        } else {
            for field in schema["properties"].as_object().into_iter().flatten()
            {
                self.root["properties"][field.0] = json!({
                    "$ref": format!("{prefix}/properties/{}", escape(field.0))
                });
                if let Some(description) = field.1.get("description") {
                    self.root["properties"][field.0]["description"] =
                        description.clone();
                }
            }
            if let Some(required) = schema["required"].as_array() {
                self.root["required"]
                    .as_array_mut()
                    .unwrap()
                    .extend(required.iter().cloned());
            }
        }
        self.definitions.insert(id, definition);
        Ok(())
    }

    /// 独立文件声明只进入目录，与应用字段分开。
    pub fn standalone(&mut self, definition: Definition) -> Result<()> {
        if self.definitions.contains_key(&definition.id) {
            return Err(magumu_run_controller::Error::Configuration(
                "配置声明名称冲突".into(),
            ));
        }
        definition.compile().map_err(configuration_error)?;
        self.definitions.insert(definition.id.clone(), definition);
        Ok(())
    }

    /// 返回独立声明，引用留在声明内部，不导出配置值。
    pub fn definition(&self, id: &str) -> Option<&Definition> {
        self.definitions.get(id)
    }

    /// 离线嵌入模型及角色候选；模型缺失可回退，角色须精确引用现有名称。
    pub fn model_candidates(&mut self, document: &Value) -> Result<()> {
        let definition =
            self.definitions.get("agent").expect("agent declaration");
        let mut schema = definition
            .schema
            .clone()
            .into_json()
            .expect("Schema is JSON");
        super::model_schema::annotate(&mut schema, document)?;
        super::role_schema::annotate(&mut schema, document);
        let definition = Definition::new("agent", schema.clone())
            .map_err(configuration_error)?;
        relocate(&mut schema, "#/definitions/agent");
        self.root["definitions"]["agent"] = schema;
        self.definitions.insert("agent".into(), definition);
        Ok(())
    }

    /// 编译本次完整集合，嵌套 definitions 互不覆盖。
    pub fn compile(&self) -> Result<CompiledDefinition> {
        self.compile_root(self.composed_schema())
    }

    /// 分层中间态仍校验所有类型、范围及未知字段；角色数组可由上层整体替换，
    /// 其非空条件只在最终配置校验。不能用此入口接受最终可运行配置。
    pub fn compile_layer(&self) -> Result<CompiledDefinition> {
        let mut root = self.composed_schema();
        root.pointer_mut("/definitions/agent/properties/roles")
            .and_then(Value::as_object_mut)
            .expect("Agent声明roles数组")
            .remove("minItems");
        // 引用存在性属于最终合成配置；后层可整体替换角色数组。
        root.pointer_mut("/definitions/agent/properties/default_role")
            .and_then(Value::as_object_mut)
            .expect("Agent声明default_role")
            .remove("enum");
        self.compile_root(root)
    }

    fn compile_root(&self, root: Value) -> Result<CompiledDefinition> {
        Definition::new("application", root)
            .and_then(|definition| definition.compile())
            .map_err(configuration_error)
    }

    fn composed_schema(&self) -> Value {
        let mut root = self.root.clone();
        // 内置名称用于编辑器候选；开放字符串分支保留第三方工厂入口。
        let names: Vec<_> = self.adapters.keys().map(|(api, _)| api).collect();
        let definitions = &mut root["definitions"]["agent"]["definitions"];
        // 编辑器候选跟随发布类型的Schema身份，避免生成空的旧名称定义。
        let provider_name =
            magumu_run_controller::ProviderConfig::schema_name();
        let provider = &mut definitions[provider_name.as_ref()];
        provider["properties"]["adapter"]["anyOf"] = json!([
            {"enum": names},
            {"type": "string"}
        ]);
        for ((api, _version), (options, parameters)) in &self.adapters {
            let selector = json!({
                "properties":{"adapter":{"const":api}},
                "required":["adapter"]
            });
            let original = root["properties"]["providers"].take();
            root["properties"]["providers"] = json!({
                "description":"Provider连接与模型目录，专属选项由所选Adapter声明。",
                "allOf":[original, {"type":"array", "items":{
                    "if":selector,
                    "then":{"properties":{
                        "options":{"$ref":format!("#/definitions/{options}")},
                        "models":{
                            "description":"当前Provider提供的模型。",
                            "type":"array", "items":{"properties":{
                                "parameters":{"$ref":format!(
                                    "#/definitions/{parameters}"
                                )}
                            }}
                        }
                    }}
                }}]
            });
        }
        let names: Vec<_> = self
            .definitions
            .keys()
            .filter_map(|id| id.strip_prefix("component."))
            .collect();
        if !names.is_empty() {
            let items = &mut root["definitions"]["application"]["definitions"]
                ["ComponentConfig"];
            items["allOf"].as_array_mut().unwrap().push(json!({
                "if": {"required": ["settings"]},
                "then": {
                    "properties": {
                        "name": {
                            "enum": names,
                            "description": "已发现声明的组件实例。"
                        }
                    }
                }
            }));
        }
        root
    }

    /// Adapter同时发布连接选项和模型参数，导出与运行时使用同一份标准Schema。
    pub fn adapter(
        &mut self,
        api: &str,
        version: u32,
        options: Value,
        parameters: Value,
    ) -> Result<()> {
        if self
            .adapters
            .keys()
            .any(|(name, major)| name == api && *major != version)
        {
            return Err(magumu_run_controller::Error::Configuration(format!(
                "Adapter引用存在多个major，服务名称须唯一：{api}"
            )));
        }
        let options = Definition::new(
            format!("adapter.{api}.v{version}.options"),
            options,
        )
        .map_err(configuration_error)?;
        let parameters = Definition::new(
            format!("adapter.{api}.v{version}.parameters"),
            parameters,
        )
        .map_err(configuration_error)?;
        for definition in [&options, &parameters] {
            let compiled = definition.compile().map_err(configuration_error)?;
            let mut embedded = compiled.schema().clone();
            relocate(
                &mut embedded,
                &format!("#/definitions/{}", definition.id),
            );
            self.root["definitions"][&definition.id] = embedded;
            self.definitions
                .insert(definition.id.clone(), definition.clone());
        }
        self.adapters
            .insert((api.into(), version), (options.id, parameters.id));
        Ok(())
    }

    /// Backend 代码发布的选项声明，按语言和协议 major 绑定实例。
    pub fn backend_options(
        &mut self,
        config: &ComponentConfig,
        definition: &Definition,
    ) -> Result<()> {
        let ComponentTarget::Backend { language, version } = &config.target
        else {
            unreachable!("checked backend declaration");
        };
        self.standalone(definition.clone())?;
        let prefix = format!("#/definitions/{}", definition.id);
        let mut schema = definition
            .schema
            .clone()
            .into_json()
            .expect("Schema is JSON");
        relocate(&mut schema, &prefix);
        self.root["definitions"][&definition.id] = schema;
        let required = if *version == 1 {
            json!(["backend"])
        } else {
            json!(["backend", "backend_version"])
        };
        let rule = json!({
            "if": {
                "properties": {
                    "backend": {
                        "const": language,
                        "description": "声明的语言。"
                    },
                    "backend_version": {
                        "const": version,
                        "description": "声明的语言协议版本。"
                    }
                },
                "required": required
            },
            "then": {
                "properties": {
                    "backend_options": {"$ref": prefix}
                }
            }
        });
        let items = &mut self.root["definitions"]["application"]["definitions"]
            ["ComponentConfig"];
        items
            .as_object_mut()
            .unwrap()
            .entry("allOf")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .unwrap()
            .push(rule);
        Ok(())
    }

    /// 加入精确候选的配置约束；实例名不成为开放的任意字典。
    pub fn component(&mut self, name: &str, schema: Value) -> Result<()> {
        let id = format!("component.{name}");
        if self.definitions.contains_key(&id) {
            return Err(magumu_run_controller::Error::Configuration(
                "组件配置声明名称冲突".into(),
            ));
        }
        let definition =
            Definition::new(&id, schema).map_err(configuration_error)?;
        definition.compile().map_err(configuration_error)?;
        let mut embedded = definition
            .schema
            .clone()
            .into_json()
            .expect("definition is JSON");
        let prefix = format!("#/definitions/{id}");
        relocate(&mut embedded, &prefix);
        self.root["definitions"][&id] = embedded;
        self.definitions.insert(id, definition);
        let rule = json!({
            "if": {
                "properties": {
                    "name": {
                        "const": name,
                        "description": "匹配声明发布的组件名称。"
                    }
                },
                "required": ["name"]
            },
            "then": {
                "properties": {
                    "settings": {"$ref": prefix}
                }
            }
        });
        let items = &mut self.root["definitions"]["application"]["definitions"]
            ["ComponentConfig"];
        items["properties"]["settings"] = json!({
            "description": "组件专属设置，仅由匹配代码摘要的发布物声明。"
        });
        let rules = items
            .as_object_mut()
            .expect("component object")
            .entry("allOf")
            .or_insert_with(|| json!([]));
        rules.as_array_mut().unwrap().push(rule);
        Ok(())
    }
}

fn escape(text: &str) -> String {
    text.replace('~', "~0").replace('/', "~1")
}

/// 使用标准 Schema 遍历，只搬移引用，不碰 examples/default 中的业务数据。
fn relocate(value: &mut Value, prefix: &str) {
    use composition_config::schemars::{
        Schema,
        transform::{RecursiveTransform, Transform},
    };
    let mut schema = Schema::try_from(value.take()).expect("compiled Schema");
    // 声明根身份保留在独立导出；嵌入包后由命名空间接管本地引用基准。
    // compile 已禁止子资源，所有引用都已核对为本地 JSON Pointer。
    schema.remove("$id");
    RecursiveTransform(|node: &mut Schema| {
        let Some(reference) = node.get("$ref").and_then(Value::as_str) else {
            return;
        };
        let Some(pointer) = reference.strip_prefix('#') else {
            return;
        };
        node.insert("$ref".into(), format!("{prefix}{pointer}").into());
    })
    .transform(&mut schema);
    *value = serde_json::to_value(schema).expect("Schema is JSON");
}

#[cfg(test)]
mod candidate_tests {
    use super::*;
    #[test]
    fn provider_candidates_keep_the_published_schema_identity() {
        let catalog = Catalog::builtin().unwrap();
        let schema = catalog.composed_schema();
        let name = magumu_run_controller::ProviderConfig::schema_name();
        let definitions = &schema["definitions"]["agent"]["definitions"];
        let provider = definitions.get(name.as_ref()).unwrap();
        assert!(provider["properties"]["adapter"]["description"].is_string());
        assert!(provider["properties"]["adapter"]["anyOf"].is_array());
        catalog.compile().unwrap();
    }

    #[test]
    fn builtin_reuse_does_not_share_mutable_candidate_annotations() {
        let baseline = Catalog::builtin().unwrap().composed_schema();
        let mut candidate = Catalog::builtin().unwrap();
        candidate.root["description"] = json!("candidate-only");
        candidate.adapters.clear();
        assert_ne!(candidate.composed_schema(), baseline);
        assert_eq!(Catalog::builtin().unwrap().composed_schema(), baseline);
    }
}
