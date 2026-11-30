//! 指令快照拼装接点。文件发现/信任/热重载属于宿主；本模块不读取磁盘。
use composition_compat::ComponentValue;
use serde::{Deserialize, Serialize};

/// 调用方传入已校验的不可变正文，来源只用于审计，不构成能力授予。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "agent.prompt_instruction_section", version = 1)]
pub struct InstructionSection {
    /// 审计来源标签，不是授权凭据
    pub source: String,
    /// 来源正文摘要值
    pub digest: String,
    /// 已冻结的可信指令正文
    pub text: String,
}

/// 固定宿主→模型→全局→浅到深项目→角色→APPEND；task/mail/history独立存放。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "agent.prompt_instructions", version = 3)]
pub struct PromptInstructions {
    /// 所有片段共同冻结的发布代次
    pub generation: u64,
    /// 最高优先级宿主协议
    pub host: Vec<InstructionSection>,
    /// 按真实远端身份选择的稳定模型层。
    #[serde(default)]
    pub model: Vec<InstructionSection>,
    /// 实时数据只进入请求尾部，排除在稳定正文和来源摘要之外。
    #[serde(default)]
    pub runtime: Option<crate::runtime_prompt::RuntimePrompt>,
    /// 用户全局规则
    pub global: Vec<InstructionSection>,
    /// 已按目录从浅到深排列的项目规则
    pub project: Vec<InstructionSection>,
    /// 当前角色规则
    pub role: Vec<InstructionSection>,
    /// 最后追加的可信规则
    pub append: Vec<InstructionSection>,
    /// 宿主技能目录；位于APPEND之后，仅保存冻结目录而非技能正文。
    pub skills: Vec<InstructionSection>,
}

impl PromptInstructions {
    /// 以角色正文创建交互规则；公共规范固定，授权由冻结工具目录表达。
    pub fn interactive(role: &str) -> Self {
        Self {
            host: super::runtime_rules::runtime_sections(),
            role: vec![InstructionSection {
                source: "role:provided".into(),
                digest: crate::instructions::text_digest(role),
                text: format!("[role instructions]\n{role}"),
            }],
            ..Self::default()
        }
    }

    /// 角色文件只替换角色层，来源保留冻结配置路径而非运行时读取句柄。
    pub fn for_role(role: &crate::Role) -> Self {
        let mut prompt = Self::interactive(&role.system_prompt);
        prompt.role[0].source = role.system_prompt_file.as_ref().map_or_else(
            || format!("role:{}", role.name),
            |path| path.display().to_string(),
        );
        prompt
    }

    /// 用实际请求目标绑定稳定模型层及尾部元数据。
    pub fn bind_runtime(&mut self, runtime: crate::runtime_prompt::RuntimePrompt) {
        self.model = runtime
            .model
            .as_deref()
            .and_then(crate::runtime_prompt::model_section)
            .into_iter()
            .collect();
        self.runtime = Some(runtime);
    }

    /// 正常生成、检视和外部执行共用实时槽位渲染器。
    pub fn render_runtime(&self, execution: &str) -> String {
        self.runtime
            .as_ref()
            .map_or_else(|| execution.to_owned(), |runtime| runtime.render(execution))
    }

    /// 公共层的来源观测；嵌入标识不是磁盘文件路径。
    pub fn host_inventory(&self) -> Vec<crate::instructions::InstructionSource> {
        self.section_inventory("runtime", &self.host)
    }

    /// 冻结来源清单与正文保持同一次组装，不包含代次字符串。
    pub fn inventory(&self) -> crate::instructions::InstructionInventory {
        let mut sources: Vec<_> = [
            ("runtime", &self.host),
            ("model", &self.model),
            ("global", &self.global),
            ("project", &self.project),
            ("role", &self.role),
            ("append", &self.append),
            ("skills", &self.skills),
        ]
        .into_iter()
        .flat_map(|(scope, sections)| self.section_inventory(scope, sections))
        .collect();
        if self.runtime.is_some() {
            let template = crate::runtime_prompt::TEMPLATE;
            sources.push(crate::instructions::InstructionSource {
                path: "embedded:agent/prompts/runtime-context.md".into(),
                canonical_path: None,
                scope: "runtime_data".into(),
                status: "embedded".into(),
                digest: crate::instructions::text_digest(template),
                bytes: template.len() as u64,
            });
        }
        let identity = sources
            .iter()
            .map(|source| source.digest.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        crate::instructions::InstructionInventory {
            generation: self.generation,
            digest: crate::instructions::text_digest(&identity),
            sources,
        }
    }

    fn section_inventory(
        &self,
        scope: &str,
        sections: &[InstructionSection],
    ) -> Vec<crate::instructions::InstructionSource> {
        sections
            .iter()
            .map(|section| crate::instructions::InstructionSource {
                path: section.source.clone(),
                canonical_path: None,
                scope: scope.into(),
                status: "frozen".into(),
                digest: section.digest.clone(),
                bytes: section.text.len() as u64,
            })
            .collect()
    }
    /// 将Context Projection.system中的冻结分层值拼装为模型正文。
    pub fn assemble(&self) -> String {
        [
            &self.host,
            &self.model,
            &self.global,
            &self.project,
            &self.role,
            &self.append,
            &self.skills,
        ]
        .into_iter()
        .flat_map(|sections| sections.iter())
        .map(|section| section.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
    }

    /// 不返回正文，便于请求/诊断记录来源而不泄漏指令全文。
    pub fn sources(&self) -> Vec<(String, String)> {
        [
            &self.host,
            &self.model,
            &self.global,
            &self.project,
            &self.role,
            &self.append,
            &self.skills,
        ]
        .into_iter()
        .flat_map(|sections| sections.iter())
        .map(|section| (section.source.clone(), section.digest.clone()))
        .collect()
    }
}

impl From<&str> for PromptInstructions {
    fn from(role: &str) -> Self {
        Self::interactive(role)
    }
}

impl From<String> for PromptInstructions {
    fn from(role: String) -> Self {
        Self::from(role.as_str())
    }
}
