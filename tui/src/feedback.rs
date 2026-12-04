//! 执行反馈使用宿主单调时钟；动画帧只影响输入上沿，正文保持缓存。
use crate::Ui;
use magumu_orchestration::{Id, RunState, ToolExecution};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(test)]
#[path = "feedback/tests.rs"]
mod runtime_tests;

// 六点位置按左上、右上、右中、右下、左下、左中顺时针循环。
const FRAMES: [char; 6] = ['⠋', '⠙', '⠸', '⠴', '⠦', '⠇'];

pub(crate) struct Clock {
    origin: Instant,
    unix_ms: u64,
    elapsed: Duration,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            origin: Instant::now(),
            unix_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            elapsed: Duration::ZERO,
        }
    }
}

impl Clock {
    pub(crate) fn advance(&mut self, now: Instant) -> bool {
        let previous = self.elapsed.as_millis() / 100;
        self.elapsed = now.saturating_duration_since(self.origin);
        previous != self.elapsed.as_millis() / 100
    }

    pub(crate) fn now_ms(&self) -> u64 {
        self.unix_ms.saturating_add(self.elapsed.as_millis() as u64)
    }

    fn frame(&self) -> char {
        FRAMES[(self.elapsed.as_millis() / 100 % 6) as usize]
    }
}

pub(crate) fn duration(ms: u64) -> String {
    if ms < 1000 {
        return format!("{ms}ms");
    }
    format!("{}.{:01}s", ms / 1000, ms % 1000 / 100)
}

pub(crate) fn tool_duration(tool: &ToolExecution, now_ms: u64) -> String {
    duration(
        tool.finished_ms
            .unwrap_or(now_ms)
            .saturating_sub(tool.started_ms),
    )
}

fn rotating(state: &RunState) -> bool {
    matches!(state, RunState::Generating | RunState::ExecutingTools)
}

pub(crate) fn active(ui: &Ui) -> bool {
    ui.snapshot
        .runs
        .values()
        .any(|run| rotating(&run.state) && current_session(ui, run))
}

fn current_session(ui: &Ui, run: &magumu_orchestration::Run) -> bool {
    ui.snapshot.agents.get(&run.agent).is_some_and(|agent| {
        ui.snapshot
            .run_sessions
            .get(&run.id)
            .is_none_or(|session| *session == agent.session)
    })
}

pub(crate) fn label(ui: &Ui, agent: Id) -> Option<String> {
    let run = ui
        .snapshot
        .runs
        .values()
        .rev()
        .find(|run| run.agent == agent && current_session(ui, run))?;
    let text = match run.state {
        RunState::Generating => "生成中",
        RunState::ExecutingTools => "执行工具",
        RunState::Compressing => "压缩上下文",
        RunState::Queued => "等待资源",
        RunState::AwaitingInput => "等待输入 / 授权",
        RunState::Cancelling => "正在收尾",
        RunState::Completed => "已完成",
        RunState::Cancelled => "已停止 / 暂停",
        RunState::Failed => "执行失败",
        RunState::Interrupted => "已中断",
    };
    let glyph = if rotating(&run.state) {
        ui.feedback_clock.frame()
    } else {
        '·'
    };
    let tool = ui
        .snapshot
        .tools
        .iter()
        .rev()
        .find(|tool| tool.run == run.id);
    let suffix = tool.map_or_else(String::new, |tool| {
        format!(
            " · {} {}",
            crate::render::safe(&tool.name),
            tool_duration(tool, ui.feedback_clock.now_ms()),
        )
    });
    Some(format!(" {glyph} {text}{suffix} "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn frames_use_only_six_dots_and_cycle(ms in 0u64..100_000) {
            let mut clock = Clock::default();
            let origin = clock.origin;
            clock.advance(origin + Duration::from_millis(ms));
            let frame = clock.frame();
            prop_assert_eq!((frame as u32 - 0x2800) & !0x3f, 0);
            clock.advance(origin + Duration::from_millis(ms + 600));
            prop_assert_eq!(clock.frame(), frame);
        }

        #[test]
        fn duration_switches_units(ms in 0u64..10_000_000) {
            let value = duration(ms);
            prop_assert_eq!(value.ends_with("ms"), ms < 1000);
            prop_assert_eq!(value.contains('.'), ms >= 1000);
        }
    }

    #[test]
    fn waiting_and_terminal_states_stop_animation() {
        for state in [
            RunState::AwaitingInput,
            RunState::Queued,
            RunState::Cancelled,
            RunState::Completed,
            RunState::Failed,
            RunState::Compressing,
        ] {
            assert!(!rotating(&state));
        }
        assert!(rotating(&RunState::Generating));
        assert!(rotating(&RunState::ExecutingTools));
    }

    #[test]
    fn virtual_clock_advances_only_on_frame_boundaries() {
        let mut clock = Clock::default();
        let origin = clock.origin;
        assert!(!clock.advance(origin + Duration::from_millis(99)));
        assert!(clock.advance(origin + Duration::from_millis(100)));
        assert_eq!(clock.frame(), FRAMES[1]);
        assert!(!clock.advance(origin + Duration::from_millis(101)));
    }
}
