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

    /// 为只读检查生成与当前有效设置对应的声明副本。
    pub(crate) fn inspection_document(&self, roles: &[Role]) -> Result<Value> {
        self.document(roles)
    }

    pub(in crate::config) fn document(&self, roles: &[Role]) -> Result<Value> {
        let mut declarations = Vec::with_capacity(roles.len());
        for role in roles {
            let current = complete(role)?;
            let original =
                self.resolved.iter().position(|old| old.name == role.name);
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

    fn resolve_document(document: Value, loaded: &[Role]) -> Result<Self> {
        let raw: Vec<RawRole> = serde_json::from_value(document.clone())
            .map_err(|error| Error::Configuration(error.to_string()))?;
        let mut roles: Vec<Role> =
            resolve(&raw)?.into_iter().map(|role| role.role).collect();
        for role in &mut roles {
            if let Some(path) = &role.system_prompt_file
                && let Some(source) = loaded.iter().find(|source| {
                    source.system_prompt_file.as_ref() == Some(path)
                        && !source.system_prompt.is_empty()
                })
            {
                role.system_prompt.clone_from(&source.system_prompt);
            }
        }
        Ok(Self::capture(
            document.as_array().expect("角色声明数组").clone(),
            roles,
        ))
    }
}

fn complete(role: &Role) -> Result<Value> {
    let mut value = serde_json::to_value(role)
        .map_err(|error| Error::Configuration(error.to_string()))?;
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
        self.role_declarations =
            RoleDeclarations::resolve_document(document, &self.roles)?;
        self.roles = self.role_declarations.resolved.clone();
        Ok(())
    }

    /// 完整更新目标节点；后代继续按各自稀疏声明继承。
    pub(crate) fn replace_role(&mut self, role: Role) -> Result<()> {
        let mut document = self.role_declarations.document(&self.roles)?;
        let values = document.as_array_mut().expect("角色声明数组");
        let mut declaration = complete(&role)?;
        if let Some(value) =
            values.iter_mut().find(|value| value["name"] == role.name)
        {
            if let Some(parent) = value.get("extends") {
                declaration["extends"] = parent.clone();
            }
            *value = declaration;
        } else {
            values.push(declaration);
        }
        let mut loaded = self.roles.clone();
        loaded.insert(0, role);
        self.role_declarations =
            RoleDeclarations::resolve_document(document, &loaded)?;
        self.roles = self.role_declarations.resolved.clone();
        Ok(())
    }

    /// 提示词更新仅覆盖提示词来源，保留工具及权限的继承方式。
    pub(crate) fn patch_role_prompt(
        &mut self,
        name: &str,
        prompt: String,
    ) -> Result<()> {
        let mut document = self.role_declarations.document(&self.roles)?;
        let value = document
            .as_array_mut()
            .expect("角色声明数组")
            .iter_mut()
            .find(|value| value["name"] == name)
            .ok_or_else(|| Error::Unknown(format!("role:{name}")))?;
        let object = value.as_object_mut().expect("角色声明对象");
        object.remove("system_prompt_file");
        object.insert("system_prompt".into(), prompt.into());
        self.role_declarations =
            RoleDeclarations::resolve_document(document, &self.roles)?;
        self.roles = self.role_declarations.resolved.clone();
        Ok(())
    }
}
