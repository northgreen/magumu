//! 语言发现入口的候选描述必须先验证；旧工厂和实例始终固定原代次
//!
//! 依赖 Prepared 与 Backend 公开客户端；仅检查描述，不替换发现或重跑业务脚本
//! 预检 Scope 显式关闭，长期代码代次租约由加载器和 host::language 持有
use super::*;
/// 在短Scope中校验Backend契约、Description和语言身份，不准备业务脚本
/// 成功或失败都关闭Scope，候选错误不能触发旧工厂重激活
pub(super) async fn preflight(
    application: &Application,
    prepared: &Prepared,
    instances: &[ComponentConfig],
) -> Result<()> {
    let ComponentTarget::Backend { language, version } = &prepared.config.target else {
        return Ok(());
    };
    let scope = application
        .scope("language.preflight", prepared.config.requires.clone())
        .await
        .map_err(bridge)?;
    let result = async {
        let context = scope.context().with_interfaces(prepared.interfaces.clone());
        let object = if let Some(library) = &prepared.library {
            library
                .object_async(&application.executor(), context.clone())
                .await
                .map_err(bridge)?
        } else {
            let value = context
                .invoke(
                    prepared
                        .probe
                        .clone()
                        .ok_or_else(|| Error::Configuration("语言组件缺少工厂".into()))?,
                    Wire::Null,
                )
                .await
                .map_err(bridge)?;
            let Wire::Object(object) = value else {
                return Err(Error::Configuration("语言组件须返回自描述对象".into()));
            };
            object
        };
        if object.fingerprint()
            != composition_compat::language::contract(language, *version)
                .fingerprint()
                .map_err(bridge)?
        {
            return Err(Error::Configuration("语言组件契约不匹配".into()));
        }
        let backend = composition_compat::language::BackendInterfaceClient::new_at(
            object,
            context,
            composition_compat::language::identity(language, *version),
        )
        .map_err(bridge)?;
        let descriptor = backend.describe().await.map_err(bridge)?;
        descriptor.validate().map_err(bridge)?;
        if descriptor.name != *language {
            return Err(Error::Configuration("语言描述与目标名称不匹配".into()));
        }
        for instance in instances {
            check_instance(
                &descriptor,
                *version,
                prepared.backend_options.as_ref(),
                instance,
            )?;
        }
        Ok(())
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and(cleanup)
}

/// 新后端只验证已配置请求，不编译脚本或重放旧实例；配置Schema与协议都必须接受。
fn check_instance(
    descriptor: &composition_compat::language::Description,
    version: u32,
    schema: Option<&composition_config::Definition>,
    instance: &ComponentConfig,
) -> Result<()> {
    if instance.backend.as_str() == descriptor.name && instance.backend_version == version {
        configuration::discovery::check_backend_options(instance, schema)?;
        descriptor
            .check(&composition_compat::language::Prepare {
                name: instance.name.clone(),
                source: String::new(),
                options: composition_compat::Data::from_json(instance.backend_options.clone())
                    .map_err(bridge)?,
                limits: instance.limits.clone(),
            })
            .map_err(bridge)?;
    }
    if let ComponentTarget::Assembly { definition, .. } = &instance.target {
        check_graph(descriptor, version, schema, definition)?;
    }
    Ok(())
}
fn check_graph(
    descriptor: &composition_compat::language::Description,
    version: u32,
    schema: Option<&composition_config::Definition>,
    definition: &composition_compat::assembly::AssemblyDefinition,
) -> Result<()> {
    let factory = &definition.factory;
    if factory.backend == descriptor.name && factory.version == version {
        let options = factory
            .backend_options
            .clone()
            .into_json()
            .map_err(bridge)?;
        if let Some(schema) = schema {
            schema
                .compile()
                .map_err(|error| Error::Configuration(error.to_string()))?
                .validate(&options)
                .map_err(|error| Error::Configuration(error.to_string()))?;
        } else if options
            .as_object()
            .is_none_or(|options| !options.is_empty())
        {
            return Err(Error::Configuration(
                "在用装配的非空后端选项缺少配置Schema".into(),
            ));
        }
        descriptor.check(&definition.request()).map_err(bridge)?;
    }
    for child in &definition.children {
        check_graph(descriptor, version, schema, &child.definition)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::language::{Description, OptionsSchema};
    use serde_json::json;
    #[test]
    fn backend_replacement_checks_both_declared_schema_and_wire_options() {
        let instance = ComponentConfig::parse(
            &json!({
                "name":"live", "backend":"future-runtime", "backend_version":2,
                "path":"unused.script", "backend_options":{"size":1},
                "target":{"kind":"service", "interface":"test.live/v1"}
            })
            .to_string(),
            Path::new("."),
        )
        .unwrap();
        let mut descriptor = Description {
            name: "future-runtime".into(),
            limits: Default::default(),
            options: OptionsSchema::Dynamic,
        };
        let schema = |kind: &str| {
            composition_config::Definition::new(
                "backend.test",
                json!({
                    "description":"后端设置", "type":"object", "additionalProperties":false,
                    "properties":{"size":{"description":"数据大小", "type":kind}},
                    "required":["size"]
                }),
            )
            .unwrap()
        };
        assert!(check_instance(&descriptor, 2, Some(&schema("string")), &instance).is_err());
        descriptor.options =
            OptionsSchema::Record(BTreeMap::from([("size".into(), OptionsSchema::String)]));
        assert!(check_instance(&descriptor, 2, Some(&schema("integer")), &instance).is_err());
        descriptor.options = OptionsSchema::Dynamic;
        assert!(check_instance(&descriptor, 2, Some(&schema("integer")), &instance).is_ok());
    }
}
