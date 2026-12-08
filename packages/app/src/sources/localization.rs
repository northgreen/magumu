//! 只读取用户显式选择的FTL；继承该配置层的可信根和路径基准。
use super::{
    ConfigSnapshot, SourceError, SourceErrorKind, SourceResult,
    files::read_text,
};
use magumu_tui::localization::{Registration, Resource};
use std::collections::BTreeMap;

/// 加载已经通过Schema校验的资源覆盖，不执行代码、模型或网络请求。
/// 相对路径在配置分层时规范化，此处重新按实际胜出来源检查可信边界。
pub fn load(
    snapshot: &ConfigSnapshot,
    settings: &magumu_i18n::Settings,
) -> SourceResult<Vec<Registration>> {
    if settings.resources.is_empty() {
        return Ok(vec![]);
    }
    let origin = snapshot
        .winners
        .get("/localization/resources")
        .and_then(|path| {
            snapshot.sources.iter().find(|source| &source.path == path)
        })
        .ok_or_else(|| {
            SourceError::new(
                SourceErrorKind::InvalidConfig,
                std::path::Path::new("localization.resources"),
            )
        })?;
    let mut registrations = BTreeMap::<String, Registration>::new();
    let mut syntax = magumu_i18n::CatalogBuilder::default();
    for resource in &settings.resources {
        let (text, _) = read_text(&resource.path, &origin.trusted_root)?;
        if text.len() > 256 * 1024 {
            return Err(SourceError::new(
                SourceErrorKind::InvalidConfig,
                &resource.path,
            ));
        }
        syntax
            .override_resource(
                &resource.namespace,
                resource.language,
                text.clone(),
            )
            .map_err(|_| {
                SourceError::new(SourceErrorKind::InvalidConfig, &resource.path)
            })?;
        registrations
            .entry(resource.namespace.clone())
            .or_insert_with(|| Registration {
                namespace: resource.namespace.clone(),
                resources: vec![],
            })
            .resources
            .push(Resource {
                language: resource.language,
                text,
            });
    }
    Ok(registrations.into_values().collect())
}
