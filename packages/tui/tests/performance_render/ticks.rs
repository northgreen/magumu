//! Pure classification of UI ticks against the actual backend busy interval.

#[derive(Clone, Copy, Debug)]
pub(super) struct Tick {
    pub planned_start_ns: u64,
    pub deadline_ns: u64,
    pub polled_ns: u64,
    pub completed_ns: u64,
}

impl Tick {
    pub fn intersects_busy(&self, busy_end_ns: u64) -> bool {
        self.polled_ns < busy_end_ns && self.completed_ns > 0
    }

    pub fn completes_during_busy(&self, busy_end_ns: u64) -> bool {
        self.intersects_busy(busy_end_ns) && self.completed_ns <= busy_end_ns
    }
}

#[derive(Default)]
pub(super) struct Trace {
    pub intervals: Vec<Tick>,
    pub ended_ns: u64,
}

pub(super) struct Summary {
    pub max_gap_ns: u64,
    pub max_lateness_ns: u64,
    pub completed_during_busy: u64,
    pub completed_after_busy: u64,
    pub intersecting_ticks: u64,
    pub plan_covers_busy: bool,
}

impl Summary {
    /// A delayed first poll after busy end provides no busy-time UI observation.
    pub fn busy_observed(&self) -> bool {
        self.plan_covers_busy && self.completed_during_busy > 0
    }
}

/// Keep postbusy completions in latency maxima so a crossing stall stays visible.
pub(super) fn summarize(ticks: &[Tick], busy_end_ns: u64) -> Summary {
    let mut previous = 0;
    let mut summary = Summary {
        max_gap_ns: 0,
        max_lateness_ns: 0,
        completed_during_busy: 0,
        completed_after_busy: 0,
        intersecting_ticks: 0,
        plan_covers_busy: ticks
            .first()
            .is_some_and(|t| t.planned_start_ns == 0)
            && ticks.last().is_some_and(|t| t.deadline_ns >= busy_end_ns)
            && ticks
                .windows(2)
                .all(|pair| pair[0].deadline_ns == pair[1].planned_start_ns),
    };
    for tick in ticks {
        summary.max_gap_ns = summary
            .max_gap_ns
            .max(tick.completed_ns.saturating_sub(previous));
        summary.max_lateness_ns = summary
            .max_lateness_ns
            .max(tick.completed_ns.saturating_sub(tick.deadline_ns));
        summary.intersecting_ticks +=
            u64::from(tick.intersects_busy(busy_end_ns));
        summary.completed_during_busy +=
            u64::from(tick.completes_during_busy(busy_end_ns));
        summary.completed_after_busy +=
            u64::from(tick.completed_ns > busy_end_ns);
        previous = tick.completed_ns;
    }
    summary
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    fn postbusy_ticks() -> Vec<Tick> {
        (0..26)
            .map(|index| Tick {
                planned_start_ns: index * 2 * MS,
                deadline_ns: (index + 1) * 2 * MS,
                polled_ns: 51 * MS + index * 1000,
                completed_ns: 52 * MS + index * 1000,
            })
            .collect()
    }

    #[test]
    fn all_postbusy_ticks_do_not_verify_busy_observation() {
        let ticks = postbusy_ticks();
        let summary = summarize(&ticks, 50 * MS);
        assert!(summary.plan_covers_busy);
        assert_eq!(summary.intersecting_ticks, 0);
        assert_eq!(summary.completed_during_busy, 0);
        assert_eq!(summary.completed_after_busy, 26);
        assert!(!summary.busy_observed());
        assert_eq!(summary.max_gap_ns, 52 * MS);
        assert_eq!(summary.max_lateness_ns, 50 * MS);
    }

    #[test]
    fn crossing_stall_is_retained_and_postbusy_completion_is_classified() {
        let mut ticks = postbusy_ticks();
        ticks[0].polled_ns = MS;
        let summary = summarize(&ticks, 50 * MS);
        assert_eq!(summary.intersecting_ticks, 1);
        assert_eq!(summary.max_gap_ns, 52 * MS);
        assert_eq!(summary.max_lateness_ns, 50 * MS);
        assert!(!summary.busy_observed());
    }

    #[test]
    fn observed_tick_preserves_later_stall_and_requires_full_plan() {
        let mut ticks = postbusy_ticks();
        ticks[0].polled_ns = MS;
        ticks[0].completed_ns = 2 * MS;
        let summary = summarize(&ticks, 50 * MS);
        assert!(summary.busy_observed());
        assert_eq!(summary.completed_during_busy, 1);
        assert_eq!(summary.completed_after_busy, 25);
        assert_eq!(summary.max_gap_ns, 50 * MS + 1000);
        assert!(!summarize(&ticks[..24], 50 * MS).busy_observed());
    }
}
