//! 窗口私有的整行动画；时钟由调用者传入，便于确定性验证。
use std::time::{Duration, Instant};

/// 沿用本机 vim-smoothie 的距离速度曲线，保留亚行进度。
#[derive(Clone, Debug)]
pub(crate) struct Motion {
    pub target: u32,
    current: u32,
    remainder: f64,
    last: Instant,
}
impl Motion {
    pub fn new(current: u32, now: Instant) -> Self {
        Self {
            target: current,
            current,
            remainder: 0.0,
            last: now,
        }
    }
    pub fn retarget(&mut self, delta: i32, limit: u32) {
        let previous = self.target;
        self.target = (i64::from(previous) + i64::from(delta))
            .clamp(0, i64::from(limit)) as u32;
        if (i64::from(previous) - i64::from(self.current)).signum()
            != (i64::from(self.target) - i64::from(self.current)).signum()
        {
            self.remainder = 0.0;
        }
    }
    pub fn active(&self) -> bool {
        self.current != self.target
    }
    /// 布局提交同时映射展示和目标锚点；小数余量仍属于当前运动。
    pub fn relocate(&mut self, current: u32, target: u32) {
        self.current = current;
        self.target = target;
    }
    pub fn tick(&mut self, now: Instant, limit: u32) -> u32 {
        self.current = self.current.min(limit);
        self.target = self.target.min(limit);
        let dt = now
            .saturating_duration_since(self.last)
            .min(Duration::from_millis(50))
            .as_secs_f64();
        self.last = now;
        let distance =
            f64::from(self.target) - f64::from(self.current) - self.remainder;
        let speed = 10.0 + 10.0 * distance.abs().powf(0.9);
        let step = (speed * dt).min(distance.abs()) * distance.signum();
        let progress = self.remainder + step;
        let integer = progress.trunc() as i64;
        self.current = (i64::from(self.current) + integer)
            .clamp(0, i64::from(limit)) as u32;
        self.remainder = progress - integer as f64;
        if self.current == self.target {
            self.remainder = 0.0;
        }
        self.current
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn targets_accumulate_reverse_and_clamp() {
        let now = Instant::now();
        let mut m = Motion::new(50, now);
        m.retarget(20, 100);
        m.tick(now + Duration::from_millis(33), 100);
        m.retarget(20, 100);
        assert_eq!(m.target, 90);
        m.retarget(-80, 100);
        assert_eq!(m.target, 10);
        let before = m.current;
        assert!(m.tick(now + Duration::from_millis(66), 100) < before);
        m.retarget(i32::MAX, 100);
        assert_eq!(m.target, 100);
        m.retarget(i32::MIN, 100);
        assert_eq!(m.target, 0);
    }
    #[test]
    fn fractional_progress_finishes_and_stops() {
        let now = Instant::now();
        let mut m = Motion::new(0, now);
        m.retarget(1, 10);
        assert_eq!(m.tick(now + Duration::from_millis(1), 10), 0);
        for ms in 2..200 {
            m.tick(now + Duration::from_millis(ms), 10);
        }
        assert_eq!(m.current, 1);
        assert!(!m.active());
        assert_eq!(m.tick(now + Duration::from_secs(20), 10), 1);
    }
    #[test]
    fn delayed_frames_and_shrinking_limits_are_bounded() {
        let now = Instant::now();
        let mut m = Motion::new(0, now);
        m.retarget(100, 100);
        assert!(m.tick(now + Duration::from_secs(10), 100) < 40);
        assert!(m.tick(now + Duration::from_secs(11), 2) <= 2);
        assert_eq!(m.target, 2);
        assert!(!m.active());
    }
}
