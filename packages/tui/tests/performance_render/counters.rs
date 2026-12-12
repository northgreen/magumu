//! Public work counters validate parser/cache paths and retain resource series.

use super::{
    Result,
    report::{Series, Unit},
    require,
};
use magumu_tui::{
    components::{CacheUsage, DesktopSession},
    scene::statistics,
};

pub(super) struct Counters {
    parsed_cold: Series,
    highlighted_cold: Series,
    parsed_warm: Series,
    highlighted_warm: Series,
    cache_bytes: Series,
    cache_entries: Series,
    history_blocks: Series,
    wrapped_partitions: Series,
}

impl Counters {
    pub fn new(prefix: &str, samples: usize) -> Self {
        let series = |suffix, unit, operation| {
            Series::new(format!("{prefix}.{suffix}"), unit, operation, samples)
        };
        Self {
            parsed_cold: series(
                "changed_prepare.markdown_parses",
                Unit::Count,
                "completed parser calls after changed source; three Prepare passes",
            ),
            highlighted_cold: series(
                "changed_prepare.highlight_requests",
                Unit::Count,
                "completed real syntax service requests after changed source",
            ),
            parsed_warm: series(
                "cached_prepare.markdown_parses",
                Unit::Count,
                "parser calls during unchanged-source managed Prepare",
            ),
            highlighted_warm: series(
                "cached_prepare.highlight_requests",
                Unit::Count,
                "syntax requests during unchanged-source managed Prepare",
            ),
            cache_bytes: series(
                "cache.bytes",
                Unit::Bytes,
                "DesktopSession.cache_usage markdown capacity accounting",
            ),
            cache_entries: series(
                "cache.entries",
                Unit::Count,
                "DesktopSession.cache_usage markdown entries",
            ),
            history_blocks: series(
                "cache.history_blocks",
                Unit::Count,
                "DesktopSession.cache_usage retained history semantic blocks",
            ),
            wrapped_partitions: series(
                "cache.wrapped_partitions",
                Unit::Count,
                "DesktopSession.cache_usage wrapped layout partitions",
            ),
        }
    }

    pub fn changed(
        &mut self,
        round: usize,
        before: statistics::Snapshot,
        after: statistics::Snapshot,
    ) -> Result<()> {
        let parsed = after.markdown - before.markdown;
        let highlighted = after.highlight - before.highlight;
        require(
            parsed > 0,
            "changed Markdown did not reach the production parser",
        )?;
        require(
            highlighted > 0,
            "changed Rust fence did not reach the real managed syntax provider",
        )?;
        self.parsed_cold.record(round, parsed);
        self.highlighted_cold.record(round, highlighted);
        Ok(())
    }

    pub fn cached(
        &mut self,
        round: usize,
        before: statistics::Snapshot,
        after: statistics::Snapshot,
    ) -> Result<()> {
        require(
            after.markdown == before.markdown,
            "warm Prepare parsed unchanged Markdown again",
        )?;
        require(
            after.highlight == before.highlight,
            "warm Prepare highlighted an unchanged fence again",
        )?;
        self.parsed_warm
            .record(round, after.markdown - before.markdown);
        self.highlighted_warm
            .record(round, after.highlight - before.highlight);
        Ok(())
    }

    pub fn cache(
        &mut self,
        round: usize,
        desktop: &DesktopSession,
    ) -> Result<()> {
        let CacheUsage {
            markdown_entries,
            markdown_bytes,
            markdown_budget,
            history_blocks,
            wrapped_partitions,
            ..
        } = desktop.cache_usage();
        require(
            markdown_bytes <= markdown_budget,
            "Markdown exceeded cache budget",
        )?;
        require(
            markdown_entries > 0 && history_blocks > 0,
            "prepared history did not populate its real caches",
        )?;
        self.cache_bytes.record(round, markdown_bytes as u64);
        self.cache_entries.record(round, markdown_entries as u64);
        self.history_blocks.record(round, history_blocks as u64);
        self.wrapped_partitions
            .record(round, wrapped_partitions as u64);
        Ok(())
    }

    pub fn into_series(self) -> Vec<Series> {
        vec![
            self.parsed_cold,
            self.highlighted_cold,
            self.parsed_warm,
            self.highlighted_warm,
            self.cache_bytes,
            self.cache_entries,
            self.history_blocks,
            self.wrapped_partitions,
        ]
    }
}
