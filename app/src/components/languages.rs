//! 语言发现入口的候选描述必须先验证；旧工厂和实例始终固定原代次
//!
//! 依赖 Prepared 与 Backend 公开客户端；仅检查描述，不替换发现或重跑业务脚本
//! 预检 Scope 显式关闭，长期代码代次租约由加载器和 host::language 持有
use super::*;
/// 在短Scope中校验Backend契约、Description和语言身份，不准备业务脚本
/// 成功或失败都关闭Scope，候选错误不能触发旧工厂重激活
pub(super) async fn preflight(application: &Application, prepared: &Prepared) -> Result<()> {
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
                .object(&application.executor(), context.clone())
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
        Ok(())
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and(cleanup)
}
