//! 指令来源的语言无关快照。文件发现属于 app；上下文只消费冻结值，不访问磁盘。
use composition_compat::ComponentValue;

#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "agent.instruction_scope", version = 1)]
pub struct InstructionScope {
    pub workspace: crate::protocol::PathValue,
    pub active: crate::protocol::PathValue,
}

impl crate::ContextBuilder {
    /// 外部上下文装配适配器复用原生压缩实现，保留 Provider 输出上限和取消语义。
    /// 这是公开 API 桥，不另建压缩策略，也不把来源文件读取放入内核。
    pub async fn compress_with_output_limit(
        &self,
        session: &crate::Session,
        model: std::rc::Rc<dyn crate::Model>,
        cancel: tokio_util::sync::CancellationToken,
        limit: Option<usize>,
    ) -> crate::Result<Option<crate::Summary>> {
        self.compress_with_limit(session, model, cancel, limit)
            .await
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, ComponentValue)]
#[component_value(name = "agent.instruction_source", version = 1)]
pub struct InstructionSource {
    /// 展示路径，不作为可逆文件句柄或授权身份使用。
    pub path: String,
    pub canonical_path: Option<String>,
    pub scope: String,
    pub status: String,
    pub digest: String,
    pub bytes: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue)]
#[component_value(name = "agent.instruction_section", version = 1)]
pub struct InstructionSection {
    pub source: InstructionSource,
    pub text: String,
}
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue)]
#[component_value(name = "agent.instruction_snapshot", version = 1)]
pub struct InstructionSnapshot {
    pub generation: u64,
    pub digest: String,
    pub sections: Vec<InstructionSection>,
    pub sources: Vec<InstructionSource>,
}
impl InstructionSnapshot {
    /// 统一使用上下文的分层指令组装器，来源和正文来自同一个冻结快照。
    pub fn prompt_for_role(&self, role: &str) -> crate::PromptInstructions {
        let mut prompt = crate::PromptInstructions {
            generation: self.generation,
            ..Default::default()
        };
        for section in &self.sections {
            let entry = crate::InstructionSection {
                source: section.source.path.clone(),
                digest: section.source.digest.clone(),
                text: format!("[{} instructions]\n{}", section.source.scope, section.text),
            };
            match section.source.scope.as_str() {
                "append" => prompt.append.push(entry),
                "global" => prompt.global.push(entry),
                _ => prompt.project.push(entry),
            }
        }
        prompt.role.push(crate::InstructionSection {
            source: "role".into(),
            digest: String::new(),
            text: format!("[role instructions]\n{role}"),
        });
        prompt
    }
    /// 宿主协议由 ContextBuilder 单独加在最前；task/mail/history 保持 user/data。
    /// 返回值归本次请求拥有，发布新代次不能修改已有 RequestRecord。
    pub fn system_for_role(&self, role: &str) -> String {
        self.prompt_for_role(role).assemble()
    }
    /// 公开来源查询不默认暴露正文；可信上下文消费者才取完整快照。
    pub fn inventory(&self) -> InstructionInventory {
        InstructionInventory {
            generation: self.generation,
            digest: self.digest.clone(),
            sources: self.sources.clone(),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, ComponentValue)]
#[component_value(name = "agent.instruction_inventory", version = 1)]
pub struct InstructionInventory {
    pub generation: u64,
    pub digest: String,
    pub sources: Vec<InstructionSource>,
}
