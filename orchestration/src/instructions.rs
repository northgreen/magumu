//! 指令来源的语言无关快照。文件发现属于 app；上下文只消费冻结值，不访问磁盘。
use composition_compat::ComponentValue;
use sha2::{Digest, Sha256};

/// 为宿主已冻结的指令正文计算统一内容摘要。
pub fn text_digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

/// 宿主指令发现的工作区与活动目录范围，不由任务正文推导
#[derive(Clone, Debug, ComponentValue, composition_compat::PortableValue)]
#[component_value(name = "agent.instruction_scope", version = 1)]
pub struct InstructionScope {
    /// 可信工作区根
    pub workspace: crate::protocol::PathValue,
    /// 当前活动目录，用于项目规则层级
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

/// 同一冻结快照中的指令来源观测，不是可读取任意文件的能力
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.instruction_source", version = 1)]
pub struct InstructionSource {
    /// 展示路径，不作为可逆文件句柄或授权身份使用。
    pub path: String,
    /// 可选的规范化展示路径，不作为授权根
    pub canonical_path: Option<String>,
    /// global/project/append 等组装范围标签
    pub scope: String,
    /// 宿主读取/信任检查状态
    pub status: String,
    /// 冻结正文摘要值
    pub digest: String,
    /// 来源字节数
    pub bytes: u64,
}
/// 与来源观测同时冻结的指令正文片段
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.instruction_section", version = 1)]
pub struct InstructionSection {
    /// 本片段对应的来源元数据
    pub source: InstructionSource,
    /// 可信规则正文，不混入任务或工具数据
    pub text: String,
}
/// 宿主发布的不可变指令代次，正文与清单必须共同冻结
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.instruction_snapshot", version = 1)]
pub struct InstructionSnapshot {
    /// 热重载发布代次
    pub generation: u64,
    /// 整个快照的摘要值
    pub digest: String,
    /// 可用的可信正文片段
    pub sections: Vec<InstructionSection>,
    /// 包含不可用来源状态的完整清单
    pub sources: Vec<InstructionSource>,
}
impl InstructionSnapshot {
    /// 统一使用上下文的分层指令组装器，来源和正文来自同一个冻结快照。
    pub fn prompt_for_role(&self, role: &str) -> crate::PromptInstructions {
        let mut prompt = crate::PromptInstructions::interactive(role);
        self.apply_to(&mut prompt);
        prompt
    }
    /// 只替换来源服务拥有的层；公共规范、角色与Skills由各自所有者冻结。
    pub fn apply_to(&self, prompt: &mut crate::PromptInstructions) {
        prompt.generation = self.generation;
        prompt.global.clear();
        prompt.project.clear();
        prompt.append.clear();
        for section in &self.sections {
            let entry = crate::InstructionSection {
                source: section.source.path.clone(),
                digest: section.source.digest.clone(),
                text: format!(
                    "[{} instructions]\n{}",
                    section.source.scope, section.text
                ),
            };
            match section.source.scope.as_str() {
                "append" => prompt.append.push(entry),
                "global" => prompt.global.push(entry),
                _ => prompt.project.push(entry),
            }
        }
    }
    /// 公共规范由分层组装器放在最前；task/mail/history保持user/data。
    /// 返回值归本次请求拥有，发布新代次不能修改已有 RequestRecord。
    pub fn system_for_role(&self, role: &str) -> String {
        self.prompt_for_role(role).assemble()
    }
    /// 公开来源查询不默认暴露正文；可信上下文消费者才取完整快照。
    pub fn inventory(&self) -> InstructionInventory {
        InstructionInventory {
            generation: self.generation,
            digest: self.digest.clone(),
            sources: crate::PromptInstructions::interactive("")
                .host_inventory()
                .into_iter()
                .chain(self.sources.clone())
                .collect(),
        }
    }

    /// 实际请求按正文层序报告来源，同时保留来源服务的信任与缺失观测。
    pub fn inventory_for_prompt(
        &self,
        prompt: &crate::PromptInstructions,
    ) -> InstructionInventory {
        let mut inventory = prompt.inventory();
        for source in &mut inventory.sources {
            if let Some(original) =
                self.sources.iter().find(|item| item.path == source.path)
            {
                *source = original.clone();
            }
        }
        let included: std::collections::BTreeSet<_> = inventory
            .sources
            .iter()
            .map(|source| source.path.clone())
            .collect();
        inventory.sources.extend(
            self.sources
                .iter()
                .filter(|source| !included.contains(&source.path))
                .cloned(),
        );
        inventory
    }
}
/// 不含指令正文的来源查询/请求记录值
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.instruction_inventory", version = 1)]
pub struct InstructionInventory {
    /// 冻结发布代次
    pub generation: u64,
    /// 冻结快照摘要值
    pub digest: String,
    /// 同代次来源列表
    pub sources: Vec<InstructionSource>,
}
