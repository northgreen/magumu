//! 远端工具状态独立标注，禁止提升成本地执行回执。
use crate::*;

impl crate::coordinator::Engine {
    pub(super) fn remote_report(
        &mut self,
        run: Id,
        report: crate::components::execution::Report,
    ) {
        let Some(execution) = self.snapshot.runs.get(&run) else {
            return;
        };
        if !self.controls.contains_key(&run) || report.id.len() > 1024 {
            return;
        }
        let agent = execution.agent;
        let id = format!("remote:{}", report.id);
        let now = crate::now_ms();
        let output = serde_json::json!({
            "remote_reported": true,
            "status": report.status,
            "value": report.output.into_json().ok(),
        });
        let finished = matches!(report.status.as_str(), "completed" | "failed");
        if let Some(tool) = self
            .snapshot
            .tools
            .iter_mut()
            .find(|tool| tool.run == run && tool.id == id)
        {
            tool.state = format!("remote_reported:{}", report.status);
            tool.output = Some(output);
            tool.finished_ms = finished.then_some(now);
        } else if self
            .snapshot
            .tools
            .iter()
            .filter(|tool| tool.run == run)
            .count()
            < 4096
        {
            self.snapshot.tools.push(ToolExecution {
                tool_session: None,
                tool_generation: 0,
                approval: None,
                id,
                run,
                agent,
                name: format!("ACP远端报告：{}", report.title),
                arguments: report.input.into_json().unwrap_or_default(),
                state: format!("remote_reported:{}", report.status),
                output: Some(output),
                error: None,
                progress: String::new(),
                started_ms: now,
                finished_ms: finished.then_some(now),
            });
        }
        self.publish(EventKind::Changed);
    }
}
