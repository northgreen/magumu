//! 配置来源由所属设置拥有；保存时仅将实际编辑的有效角色转为完整声明。
use super::*;
use serde_json::Value;

/// 经过 RawRole 解析校验的原声明及对应有效值；随 AgentSettings 独立克隆。
#[derive(Clone, Debug, Default)]
pub struct RoleDeclarations {
    raw: Vec<Value>,
    resolved: Vec<Role>,
}

impl RoleDeclarations {
    pub(super) fn capture(raw: Vec<Value>, resolved: Vec<Role>) -> Self {
        Self { raw, resolved }
    }

    /// 返回声明的可信副本，用于配置来源检视。
    pub fn declarations(&self) -> Result<Vec<RawRole>> {
        serde_json::from_value(Value::Array(self.raw.clone()))
            .map_err(|error| Error::Configuration(error.to_string()))
    }

    pub(in crate::config) fn document(&self, roles: &[Role]) -> Result<Value> {
        let mut declarations = Vec::with_capacity(roles.len());
        for role in roles {
            let current = complete(role)?;
            let original = self.resolved.iter().position(|old| old.name == role.name);
            let declaration = match original {
                Some(index) if complete(&self.resolved[index])? == current => {
                    self.raw[index].clone()
                }
                Some(index) => {
                    let mut edited = current;
                    // 完整修改保留显式父身份，后代仍引用同一节点。
                    if let Some(parent) = self.raw[index].get("extends") {
                        edited["extends"] = parent.clone();
                    }
                    edited
                }
                None => current,
            };
            declarations.push(declaration);
        }
        let document = Value::Array(declarations);
        let raw: Vec<RawRole> = serde_json::from_value(document.clone())
            .map_err(|error| Error::Configuration(error.to_string()))?;
        resolve(&raw)?;
        Ok(document)
    }
}

fn complete(role: &Role) -> Result<Value> {
    let mut value =
        serde_json::to_value(role).map_err(|error| Error::Configuration(error.to_string()))?;
    let object = value.as_object_mut().expect("Role序列化为对象");
    object.retain(|_, value| !value.is_null());
    if object.contains_key("system_prompt_file") {
        object.remove("system_prompt");
    }
    object.insert("mode".into(), "replace".into());
    Ok(value)
}

impl super::super::declarations::AgentSettings {
    /// 同步直接编辑的 roles 并按原父图重算后代；失败保留当前设置。
    /// 编辑过的有效角色转为完整 replace 声明，其余沿用稀疏来源。
    /// 保存自动采用同一规则；执行前调用本方法可立即刷新内存后代。
    pub fn sync_role_declarations(&mut self) -> Result<()> {
        let document = self.role_declarations.document(&self.roles)?;
        let raw: Vec<RawRole> = serde_json::from_value(document.clone())
            .map_err(|error| Error::Configuration(error.to_string()))?;
        let roles = resolve(&raw)?.into_iter().map(|role| role.role).collect();
        let declarations = document.as_array().expect("角色声明数组").clone();
        self.role_declarations = RoleDeclarations::capture(declarations, roles);
        self.roles = self.role_declarations.resolved.clone();
        Ok(())
    }
}
