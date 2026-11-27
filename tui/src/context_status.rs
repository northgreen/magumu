//! 用量显示只消费冻结ContextUsage，禁止界面重新计数或构建请求。
use magumu_agent::{ContextUsage, ContextUsagePart, Id, Snapshot};

/// 同一次冻结请求的显示快照；缺失时显示未知。
#[derive(Clone, Debug)]
pub struct ContextStatus {
    /// 所属agent，避免跨agent显示旧预算。
    pub agent: Id,
    /// 请求冻结时的上下文修订。
    pub revision: u64,
    /// 最近实际请求或只读候选，并说明估算口径。
    pub source: String,
    /// 输入总量，包含图片。
    pub used: u64,
    /// 模型硬窗口。
    pub capacity: u64,
    /// 扣除预留与安全余量的实际输入上限。
    pub input_budget: u64,
    /// 独立输出预留。
    pub output_reserve: u64,
    /// 互斥分量，由后端给出。
    pub parts: Vec<ContextPart>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composition_bar_preserves_width_and_fractional_percentages() {
        let mut status = ContextStatus {
            agent: 1,
            revision: 0,
            source: "test".into(),
            used: 1000,
            capacity: 2000,
            input_budget: 1500,
            output_reserve: 500,
            parts: vec![
                ContextPart {
                    name: "System".into(),
                    tokens: 333,
                },
                ContextPart {
                    name: "History".into(),
                    tokens: 667,
                },
            ],
        };
        assert_eq!(status.bar_cells(48), vec![16, 32]);
        assert!((status.part_percent(333) - 33.3).abs() < 0.001);
        assert_eq!(
            status.budget_label(),
            "已用 66.7% · 剩余 500 tokens （33.3%）"
        );
        status.used = 1600;
        assert!(status.budget_label().contains("剩余 0 tokens （0.0%）"));
        assert!(status.budget_label().contains("超出 100 tokens"));
        status.used = 1000;
        for width in 0..80 {
            assert_eq!(status.bar_cells(width).iter().sum::<usize>(), width);
        }
        status.used = 0;
        for part in &mut status.parts {
            part.tokens = 0;
        }
        assert_eq!(status.bar_cells(48), vec![0, 0]);
        assert_eq!(status.part_percent(0), 0.0);
        status.input_budget = 0;
        assert_eq!(status.budget_label(), "已用未知 · 剩余未知");
    }
}
/// 每段保留名称和数字，单色终端也可读。
#[derive(Clone, Debug)]
pub struct ContextPart {
    /// 固定语义名称。
    pub name: String,
    /// 后端给出的同次计数。
    pub tokens: u64,
}
impl ContextPart {
    pub(crate) fn group(&self) -> &'static str {
        match self.name.as_str() {
            "System" => "context.system",
            "Tools" => "context.tools",
            "M0" => "context.baseline",
            "M1" => "context.increment",
            "History" => "context.history",
            "Current" => "context.current",
            "Runtime" => "context.runtime",
            "Image" => "context.image",
            _ => "ui.muted",
        }
    }
}
impl ContextStatus {
    /// 总体使用与余量采用可用输入预算，超预算时余量固定为零。
    pub(crate) fn budget_label(&self) -> String {
        if self.input_budget == 0 {
            return "已用未知 · 剩余未知".into();
        }
        let remaining = self.input_budget.saturating_sub(self.used);
        let used_percent = self.used as f64 * 100.0 / self.input_budget as f64;
        let remaining_percent = remaining as f64 * 100.0 / self.input_budget as f64;
        let mut label = format!(
            "已用 {used_percent:.1}% · 剩余 {remaining} tokens \
             （{remaining_percent:.1}%）"
        );
        if self.used > self.input_budget {
            label.push_str(&format!(" · 超出 {} tokens", self.used - self.input_budget));
        }
        label
    }

    /// 将输入组成分配到固定列数；最大余数补齐，细小部分不强占额外格。
    /// 色条表达输入内部占比，窗口使用率单独显示，避免混淆两个分母。
    pub(crate) fn bar_cells(&self, width: usize) -> Vec<usize> {
        let total = self
            .parts
            .iter()
            .map(|part| u128::from(part.tokens))
            .sum::<u128>();
        if total == 0 {
            return vec![0; self.parts.len()];
        }
        let mut cells = self
            .parts
            .iter()
            .map(|part| (u128::from(part.tokens) * width as u128 / total) as usize)
            .collect::<Vec<_>>();
        let mut order = (0..self.parts.len()).collect::<Vec<_>>();
        order.sort_by_key(|&index| {
            std::cmp::Reverse(u128::from(self.parts[index].tokens) * width as u128 % total)
        });
        let missing = width.saturating_sub(cells.iter().sum());
        for index in order.into_iter().take(missing) {
            cells[index] += 1;
        }
        cells
    }

    /// 单个分量占完整输入的百分比；空输入统一显示0，保持估算口径。
    pub(crate) fn part_percent(&self, tokens: u64) -> f64 {
        if self.used == 0 {
            0.0
        } else {
            tokens as f64 * 100.0 / self.used as f64
        }
    }

    pub(crate) fn from_usage(agent: Id, revision: u64, source: &str, usage: &ContextUsage) -> Self {
        Self {
            agent,
            revision,
            source: format!("{source} · 分项估算"),
            used: usage.input as u64,
            capacity: usage.capacity as u64,
            input_budget: usage.input_budget as u64,
            output_reserve: usage.output_reserve as u64,
            parts: usage
                .segments
                .iter()
                .map(|part| ContextPart {
                    name: match part.part {
                        ContextUsagePart::System => "System",
                        ContextUsagePart::Tools => "Tools",
                        ContextUsagePart::Baseline => "M0",
                        ContextUsagePart::Increment => "M1",
                        ContextUsagePart::History => "History",
                        ContextUsagePart::Current => "Current",
                        ContextUsagePart::Runtime => "Runtime",
                        ContextUsagePart::Image => "Image",
                    }
                    .into(),
                    tokens: part.tokens as u64,
                })
                .collect(),
        }
    }
    pub(crate) fn latest(snapshot: &Snapshot, agent: Id) -> Option<Self> {
        let model = &snapshot.agents.get(&agent)?.model;
        // 只读取最新请求的八个计数，正文Delta不会触发历史或tokenizer扫描。
        let request = snapshot
            .runs
            .values()
            .rev()
            .filter(|run| run.agent == agent)
            .flat_map(|run| run.requests.iter().rev())
            .find(|request| &request.model == model)?;
        Some(Self::from_usage(
            agent,
            request.context_revision,
            "最近实际请求",
            request.context_usage.as_ref()?,
        ))
    }
}
