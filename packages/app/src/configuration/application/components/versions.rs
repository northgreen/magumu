//! 从同一配置的明确后端发布与依赖引用解析省略的消费方 major。
use magumu_run_controller::{Error, Result};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// 仅补全可由声明唯一确定的引用；同名多个 major 必须显式选择。
/// 生产者的目标版本属于协议身份，默认值由各工厂合同定义。
pub fn resolve(document: &mut Value) -> Result<()> {
    let Some(components) =
        document.get_mut("components").and_then(Value::as_array_mut)
    else {
        return Ok(());
    };
    let mut available = BTreeMap::<String, BTreeSet<u32>>::new();
    for component in components.iter() {
        let target = &component["target"];
        if target["kind"] == "backend"
            && let Some(name) = target["language"].as_str()
        {
            let major =
                target.get("version").and_then(Value::as_u64).unwrap_or(1);
            let major = u32::try_from(major).map_err(|_| {
                Error::Configuration("Backend major 超界".into())
            })?;
            available.entry(name.into()).or_default().insert(major);
        }
    }
    for component in components {
        if component.get("backend_version").is_some() {
            continue;
        }
        let Some(name) = component["backend"].as_str() else {
            continue;
        };
        if name == "native" {
            continue;
        }
        let prefix = composition_compat::language::identity(name, 1).key();
        let prefix = prefix.rsplit_once("/v").expect("后端身份含major").0;
        let referenced = component
            .get("requires")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter_map(|reference| reference.rsplit_once("/v"))
            .filter(|(base, _)| *base == prefix)
            .filter_map(|(_, major)| major.parse::<u32>().ok())
            .collect::<BTreeSet<_>>();
        let candidates = if referenced.is_empty() {
            available.get(name).cloned().unwrap_or_default()
        } else {
            referenced
        };
        if candidates.len() > 1 {
            return Err(Error::Configuration(format!(
                "Backend {name} 存在多个major；请明确 backend_version"
            )));
        }
        if let Some(major) = candidates.first() {
            component["backend_version"] = (*major).into();
        }
    }
    Ok(())
}
